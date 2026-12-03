import { DatePipe } from '@angular/common';
import { ChangeDetectionStrategy, Component, computed, inject, input, resource, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { RouterLink } from '@angular/router';
import {
  Alert,
  Badge,
  Button,
  Empty,
  FormField,
  Input,
  Link,
  NumericCell,
  Select,
  Spinner,
  Table,
} from '@odinscode/carbide-ng-core';
import { iconSearch } from '@odinscode/carbide-ng-icons';
import { Api, type EntryFilter, type EntryKind } from '../api';
import { entryStatus, KIND_LABEL } from './labels';

const KINDS: EntryKind[] = ['decision', 'rule', 'fact', 'note', 'state'];

@Component({
  selector: 'am-entries',
  imports: [Empty, DatePipe, FormsModule, RouterLink, Alert, Badge, Button, FormField, Input, Link, NumericCell, Select, Spinner, Table],
  templateUrl: './entries.html',
  styleUrl: './entries.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class EntriesPage {
  protected readonly iconSearch = iconSearch;
  private readonly api = inject(Api);
  readonly project = input.required<string>();

  protected readonly kinds = KINDS;
  protected readonly kindLabel = KIND_LABEL;
  protected readonly entryStatus = entryStatus;

  protected readonly kind = signal<EntryKind | ''>('');
  protected readonly status = signal<EntryFilter>('current');
  protected readonly text = signal('');
  /** The query of the last meaning search; empty shows the listing. */
  protected readonly query = signal('');

  protected readonly listing = resource({
    params: () => ({ project: this.project(), kind: this.kind() || null, status: this.status() }),
    loader: ({ params }) => this.api.entries(params.project, params.kind, params.status),
  });

  protected readonly hits = resource({
    params: () => (this.query() ? { project: this.project(), query: this.query(), kind: this.kind() || null } : undefined),
    loader: ({ params }) => this.api.search(params.project, params.query, params.kind),
  });

  protected readonly filtered = computed(() => {
    const needle = this.text().trim().toLowerCase();
    const entries = this.listing.value() ?? [];
    if (!needle) {
      return entries;
    }
    return entries.filter(
      (entry) =>
        entry.path.toLowerCase().includes(needle) ||
        entry.summary.toLowerCase().includes(needle) ||
        entry.tags.some((tag) => tag.toLowerCase().includes(needle)),
    );
  });

  /** Search hits under the chosen status; the meaning search itself only finds current entries. */
  protected readonly shownHits = computed(() => {
    const hits = this.hits.value() ?? [];
    if (this.status() === 'all' || this.status() === 'current') {
      return hits;
    }
    const listed = new Set((this.listing.value() ?? []).map((entry) => entry.path));
    return hits.filter((hit) => listed.has(hit.path));
  });

  protected search(): void {
    this.query.set(this.text().trim());
  }

  protected clearSearch(): void {
    this.query.set('');
  }
}
