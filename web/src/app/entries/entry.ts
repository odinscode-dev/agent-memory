import { DatePipe } from '@angular/common';
import { HttpErrorResponse } from '@angular/common/http';
import { ChangeDetectionStrategy, Component, computed, inject, input, resource, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { RouterLink } from '@angular/router';
import {
  Alert,
  Badge,
  Button,
  Diff,
  FormField,
  Input,
  Link,
  Select,
  Spinner,
  Textarea,
} from '@odinscode/carbide-ng-core';
import { Api, type Entry, type EntryVersion, type Relation, type RelationKind } from '../api';
import { DIFF_LABELS, entryStatus, KIND_LABEL, RELATION_LABEL } from './labels';

/** An entry version as one text, so two versions can be compared line by line. */
function asText(version: EntryVersion): string {
  const head = [
    `Art: ${KIND_LABEL[version.kind]}`,
    `Zeile: ${version.summary}`,
    `Tags: ${version.tags.join(', ') || '–'}`,
    `Gültig bis: ${version.valid_until ?? '–'}`,
  ];
  const parts = [head.join('\n'), version.overview?.trim(), version.body.trim()].filter(Boolean);
  return parts.join('\n\n');
}

interface Draft {
  summary: string;
  overview: string;
  body: string;
  tags: string;
  validUntil: string;
}

/** The local calendar day of a point in time, as `yyyy-mm-dd`. */
function localDay(iso: string): string {
  const date = new Date(iso);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;
}

/** The expiry to save: unchanged if the day is the same, else the end of the chosen local day. */
function validUntil(day: string, before: string | null): string | null {
  if (!day) {
    return null;
  }
  if (before && localDay(before) === day) {
    return before;
  }
  return new Date(`${day}T23:59:59`).toISOString();
}

@Component({
  selector: 'am-entry',
  imports: [DatePipe, FormsModule, RouterLink, Alert, Badge, Button, Diff, FormField, Input, Link, Select, Spinner, Textarea],
  templateUrl: './entry.html',
  styleUrl: './entry.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class EntryPage {
  private readonly api = inject(Api);
  readonly project = input.required<string>();
  readonly path = input.required<string>();

  protected readonly kindLabel = KIND_LABEL;
  protected readonly relationLabel = RELATION_LABEL;
  protected readonly relationKinds: RelationKind[] = ['relates_to', 'extends', 'derived_from', 'supersedes'];

  protected readonly entry = resource({
    params: () => ({ path: this.path() }),
    loader: ({ params }) => this.api.entry(params.path),
  });
  protected readonly versions = resource({
    params: () => ({ path: this.path() }),
    loader: ({ params }) => this.api.versions(params.path),
  });

  protected readonly status = computed(() => {
    const entry = this.entry.value();
    if (!entry) {
      return null;
    }
    const expired = entry.valid_until !== null && new Date(entry.valid_until) <= new Date();
    const supersededBy = entry.relations.filter((r) => r.kind === 'supersedes' && !r.outgoing).map((r) => r.path);
    return entryStatus({ expired, superseded_by: supersededBy });
  });

  protected readonly busy = signal(false);
  protected readonly error = signal<string | null>(null);
  protected readonly draft = signal<Draft | null>(null);
  protected readonly confirmForget = signal(false);
  protected readonly newRelation = signal<{ kind: RelationKind; path: string }>({ kind: 'relates_to', path: '' });
  protected readonly newerPath = signal('');

  /** The version whose changes are shown, against the one before it. */
  protected readonly shownVersion = signal<number | null>(null);
  protected readonly diffLabels = DIFF_LABELS;
  protected readonly compare = computed(() => {
    const versions = this.versions.value() ?? [];
    const shown = this.shownVersion() ?? versions[0]?.version;
    const index = versions.findIndex((v) => v.version === shown);
    const after = versions[index];
    if (index < 0 || !after) {
      return null;
    }
    const before = versions[index + 1];
    return {
      before: before ? asText(before) : '',
      after: asText(after),
      beforeLabel: before ? `Version ${before.version}` : 'leer',
      afterLabel: `Version ${after.version}`,
    };
  });
  protected readonly previousVersion = computed(() => {
    const versions = this.versions.value() ?? [];
    const shown = this.shownVersion() ?? versions[0]?.version;
    const index = versions.findIndex((v) => v.version === shown);
    return index >= 0 ? (versions[index + 1]?.version ?? null) : null;
  });

  protected edit(entry: Entry): void {
    this.draft.set({
      summary: entry.summary,
      overview: entry.overview ?? '',
      body: entry.body,
      tags: entry.tags.join(', '),
      validUntil: entry.valid_until ? localDay(entry.valid_until) : '',
    });
  }

  protected updateDraft(change: Partial<Draft>): void {
    this.draft.update((draft) => (draft ? { ...draft, ...change } : draft));
  }

  protected async save(entry: Entry): Promise<void> {
    const draft = this.draft();
    if (!draft || !draft.summary.trim()) {
      return;
    }
    await this.run(async () => {
      await this.api.remember({
        path: entry.path,
        kind: entry.kind,
        summary: draft.summary,
        overview: draft.overview.trim() || null,
        body: draft.body,
        tags: draft.tags.split(',').map((t) => t.trim()).filter(Boolean),
        valid_until: validUntil(draft.validUntil, entry.valid_until),
        extra: entry.extra,
        code_refs: entry.code_refs,
      });
      this.draft.set(null);
      this.shownVersion.set(null);
    });
  }

  protected async forget(entry: Entry): Promise<void> {
    await this.run(async () => {
      await this.api.forget(entry.path);
      this.confirmForget.set(false);
    });
  }

  protected async removeRelation(entry: Entry, relation: Relation): Promise<void> {
    const change = relation.outgoing
      ? { from: entry.path, kind: relation.kind, to: relation.path }
      : { from: relation.path, kind: relation.kind, to: entry.path };
    await this.run(() => this.api.unrelate(change));
  }

  protected async addRelation(entry: Entry): Promise<void> {
    const { kind, path } = this.newRelation();
    if (!path.trim()) {
      return;
    }
    await this.run(async () => {
      await this.api.relate({ from: entry.path, kind, to: path.trim() });
      this.newRelation.set({ kind: 'relates_to', path: '' });
    });
  }

  protected async markSuperseded(entry: Entry): Promise<void> {
    const newer = this.newerPath().trim();
    if (!newer) {
      return;
    }
    await this.run(async () => {
      await this.api.relate({ from: newer, kind: 'supersedes', to: entry.path });
      this.newerPath.set('');
    });
  }

  private async run(action: () => Promise<unknown>): Promise<void> {
    this.busy.set(true);
    this.error.set(null);
    try {
      await action();
      this.entry.reload();
      this.versions.reload();
    } catch (error) {
      const message =
        error instanceof HttpErrorResponse && typeof error.error?.error === 'string' ? error.error.error : null;
      this.error.set(message ?? 'Das hat nicht geklappt.');
    } finally {
      this.busy.set(false);
    }
  }
}
