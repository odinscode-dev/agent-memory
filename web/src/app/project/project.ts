import { DatePipe } from '@angular/common';
import { ChangeDetectionStrategy, Component, computed, inject, input, resource, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { Router, RouterLink } from '@angular/router';
import { Alert, Badge, Button, FormField, Input, Link, ShareBar, Spinner, Tag } from '@odinscode/carbide-ng-core';
import {
  Icon,
  iconAdd,
  iconArrowRight,
  iconChartNetwork,
  iconCheckmark,
  iconDocument,
  iconHelp,
  iconHistory,
  iconListChecked,
  iconNotebook,
  iconSkillLevel,
} from '@odinscode/carbide-ng-icons';
import { marked } from 'marked';
import { CondenseButton } from '../condense';
import { CondenseResult, CondenseResults } from '../condense-result';
import { Projects } from '../projects';
import { Waiting, reloadEvery } from '../waiting';
import { Api, type EntryKind, total } from '../api';
import { KIND_LABEL } from '../entries/labels';
import { progressParts, since } from '../home/home';
import { stateParts } from './state';

const KIND_PLURAL: Partial<Record<EntryKind, string>> = {
  decision: 'Entscheidungen',
  rule: 'Regeln',
  fact: 'Fakten',
  note: 'Notizen',
};

const STATE_DAYS = 14;

@Component({
  selector: 'am-project',
  imports: [
    CondenseButton,
    CondenseResult,
    DatePipe,
    FormsModule,
    RouterLink,
    Alert,
    Badge,
    Button,
    FormField,
    Icon,
    Input,
    Link,
    ShareBar,
    Spinner,
    Tag,
  ],
  templateUrl: './project.html',
  styleUrl: './project.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ProjectPage {
  private readonly api = inject(Api);
  private readonly waiting = inject(Waiting);
  protected readonly results = inject(CondenseResults);
  readonly project = input.required<string>();

  protected readonly icons = {
    add: iconAdd,
    arrow: iconArrowRight,
    graph: iconChartNetwork,
    check: iconCheckmark,
    entries: iconDocument,
    help: iconHelp,
    sessions: iconHistory,
    tasks: iconListChecked,
    briefing: iconNotebook,
    skills: iconSkillLevel,
  };
  protected readonly total = total;
  protected readonly progressParts = progressParts;
  protected readonly since = since;
  protected readonly kindLabel = KIND_LABEL;

  protected readonly cockpit = resource({
    params: () => ({ project: this.project() }),
    loader: ({ params }) => this.api.cockpit(params.project),
  });
  private readonly reloadsCockpit = reloadEvery(this.cockpit);
  protected readonly data = computed(() => (this.cockpit.hasValue() ? this.cockpit.value() : undefined));

  protected readonly state = computed(() => {
    const entry = this.data()?.state;
    return entry ? stateParts(entry.body) : null;
  });
  protected readonly stateHtml = computed(() => {
    const entry = this.data()?.state;
    return entry ? (marked.parse(entry.body, { async: false, gfm: true }) as string) : '';
  });
  protected readonly restHtml = computed(() => {
    const rest = this.state()?.rest;
    return rest ? (marked.parse(rest, { async: false, gfm: true }) as string) : '';
  });
  protected readonly showWholeState = signal(false);

  protected readonly stateExpires = computed(() => {
    const entry = this.data()?.state;
    if (!entry) {
      return '';
    }
    const left = STATE_DAYS - Math.floor((Date.now() - new Date(entry.updated_at).getTime()) / 86_400_000);
    return left <= 0 ? 'verfallen' : left === 1 ? 'verfällt morgen' : `verfällt in ${left} Tagen`;
  });

  protected readonly waitingCount = computed(() => {
    const d = this.data();
    return d ? d.waiting.length + d.failed.length + (d.sessions.uncondensed > 0 ? 1 : 0) : 0;
  });

  protected readonly agents = computed(
    () => new Set((this.data()?.active ?? []).map((a) => a.session ?? a.client)).size,
  );

  protected readonly kindLine = computed(() => {
    const byKind = this.data()?.entries.by_kind ?? {};
    return Object.entries(byKind)
      .map(([kind, n]) => `${n} ${n === 1 ? KIND_LABEL[kind as EntryKind] : (KIND_PLURAL[kind as EntryKind] ?? kind)}`)
      .join(', ');
  });

  protected readonly allCounts = computed(() => {
    const lists = this.data()?.task_lists ?? [];
    const sum = { open: 0, in_progress: 0, done: 0, needs_input: 0, failed: 0 };
    for (const list of lists) {
      for (const key of Object.keys(sum) as (keyof typeof sum)[]) {
        sum[key] += list.counts[key];
      }
    }
    return sum;
  });

  protected hours(seconds: number): string {
    const minutes = Math.round(seconds / 60);
    return `${Math.floor(minutes / 60)}:${String(minutes % 60).padStart(2, '0')} h`;
  }

  protected activeIn(list: string) {
    return (this.data()?.active ?? []).filter((a) => a.list === list);
  }

  private readonly router = inject(Router);
  private readonly projects = inject(Projects);
  protected readonly confirmDelete = signal(false);
  protected readonly deleteName = signal('');
  protected readonly deleting = signal(false);
  protected readonly deleteError = signal<string | null>(null);

  protected async deleteProject(): Promise<void> {
    if (this.deleteName() !== this.project()) {
      return;
    }
    this.deleting.set(true);
    this.deleteError.set(null);
    try {
      await this.api.deleteProject(this.project(), this.deleteName());
      this.projects.current.set(null);
      this.projects.list.reload();
      this.waiting.reload();
      await this.router.navigate(['/']);
    } catch {
      this.deleteError.set('Das Projekt ließ sich nicht löschen.');
    } finally {
      this.deleting.set(false);
    }
  }

  protected condensed(): void {
    this.cockpit.reload();
    this.waiting.reload();
  }
}
