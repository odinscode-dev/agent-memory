import { DatePipe } from '@angular/common';
import { HttpErrorResponse } from '@angular/common/http';
import { ChangeDetectionStrategy, Component, computed, inject, input, resource, signal } from '@angular/core';
import { RouterLink } from '@angular/router';
import { Alert, Badge, Button, Diff, Link, Spinner } from '@odinscode/carbide-ng-core';
import { Api, type SkillFile } from '../api';
import { DIFF_LABELS } from '../entries/labels';

@Component({
  selector: 'am-skill',
  imports: [DatePipe, RouterLink, Alert, Badge, Button, Diff, Link, Spinner],
  templateUrl: './skill.html',
  styleUrl: './skill.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class SkillPage {
  private readonly api = inject(Api);
  readonly project = input.required<string>();
  readonly name = input.required<string>();
  readonly scope = input<string>('project');

  /** The project the skill belongs to, or null for a global skill. */
  protected readonly owner = computed(() => (this.scope() === 'global' ? null : this.project()));

  protected readonly versions = resource({
    params: () => ({ owner: this.owner(), name: this.name() }),
    loader: ({ params }) => this.api.skillVersions(params.owner, params.name),
  });

  /** The version shown; the newest when nothing is chosen. */
  protected readonly chosen = signal<number | null>(null);
  protected readonly shownVersion = computed(() => this.chosen() ?? this.versions.value()?.[0]?.version ?? null);
  protected readonly currentVersion = computed(() => this.versions.value()?.find((v) => v.current)?.version ?? null);

  protected readonly skill = resource({
    params: () => {
      const version = this.shownVersion();
      return version === null ? undefined : { owner: this.owner(), name: this.name(), version };
    },
    loader: ({ params }) => this.api.skillVersion(params.owner, params.name, params.version),
  });
  protected readonly current = resource({
    params: () => {
      const version = this.currentVersion();
      return version === null || version === this.shownVersion()
        ? undefined
        : { owner: this.owner(), name: this.name(), version };
    },
    loader: ({ params }) => this.api.skillVersion(params.owner, params.name, params.version),
  });

  protected readonly openFile = signal<string | null>(null);
  protected readonly file = computed<SkillFile | null>(() => {
    const files = this.skill.value()?.files ?? [];
    return files.find((f) => f.path === this.openFile()) ?? files.find((f) => f.path === 'SKILL.md') ?? files[0] ?? null;
  });

  /** Changes from the shown older version to the current one, for the open file. */
  protected readonly diff = computed(() => {
    const file = this.file();
    const current = this.current.value();
    if (!file || !current || file.base64) {
      return null;
    }
    const now = current.files.find((f) => f.path === file.path);
    return { before: file.content, after: now?.content ?? '' };
  });
  protected readonly diffLabels = DIFF_LABELS;

  protected readonly busy = signal(false);
  protected readonly message = signal<{ status: 'positive' | 'negative'; text: string } | null>(null);

  protected choose(version: number): void {
    this.chosen.set(version);
    this.message.set(null);
  }

  protected async restore(version: number): Promise<void> {
    this.busy.set(true);
    this.message.set(null);
    try {
      const saved = await this.api.restoreSkill(this.owner(), this.name(), version);
      this.message.set({
        status: 'positive',
        text: saved.changed
          ? `Version ${version} ist jetzt als Version ${saved.skill.version} aktuell. Agenten bekommen sie beim nächsten Sitzungsstart.`
          : `Version ${version} entspricht schon der aktuellen; nichts geändert.`,
      });
      this.chosen.set(null);
      this.versions.reload();
    } catch (error) {
      const text = error instanceof HttpErrorResponse && typeof error.error?.error === 'string' ? error.error.error : null;
      this.message.set({ status: 'negative', text: text ?? 'Das Zurückholen ging schief.' });
    } finally {
      this.busy.set(false);
    }
  }
}
