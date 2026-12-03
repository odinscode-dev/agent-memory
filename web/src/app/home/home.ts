import { DatePipe } from '@angular/common';
import { ChangeDetectionStrategy, Component, computed, inject, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { RouterLink } from '@angular/router';
import {
  Alert,
  Badge,
  Button,
  Link,
  Segment,
  Segments,
  ShareBar,
  type SharePart,
  Spinner,
  StatusLine,
  Table,
} from '@odinscode/carbide-ng-core';
import { Icon, iconRenew, iconSend } from '@odinscode/carbide-ng-icons';
import { Api, type ActiveTask, type EmbeddingBacklog, type ProjectOverview, type TaskCounts, total, type WaitingQuestion } from '../api';
import { CondenseResult, CondenseResults } from '../condense-result';
import { CondenseButton } from '../condense';
import { Waiting } from '../waiting';

type Filter = 'all' | 'questions' | 'failed' | 'condense';

/** Parts of a list's progress in state colors; open tasks stay track. */
/** Parts of a progress bar. "erledigt" always comes first, also at zero: the bar shows its share. */
export function progressParts(counts: TaskCounts): SharePart[] {
  return [
    { label: 'erledigt', value: counts.done, color: 'var(--cng-status-positive-fg)' },
    { label: 'in Arbeit', value: counts.in_progress, color: 'var(--cng-status-info-fg)' },
    { label: 'Rückfrage', value: counts.needs_input, color: 'var(--cng-status-critical-fg)' },
    { label: 'gescheitert', value: counts.failed, color: 'var(--cng-status-negative-fg)' },
    { label: 'offen', value: counts.open, color: 'var(--cng-border-subtle)' },
  ];
}

/** "seit 12 min", "seit 3 h", or the date. */
export function since(iso: string | null, now = Date.now()): string {
  if (!iso) {
    return '';
  }
  const minutes = Math.max(0, Math.round((now - new Date(iso).getTime()) / 60_000));
  if (minutes < 60) {
    return `seit ${minutes} min`;
  }
  if (minutes < 24 * 60) {
    return `seit ${Math.round(minutes / 60)} h`;
  }
  return `seit ${new Date(iso).toLocaleDateString('de-DE')}`;
}

@Component({
  selector: 'am-home',
  imports: [
    CondenseButton,
    CondenseResult,
    DatePipe,
    FormsModule,
    RouterLink,
    Alert,
    Badge,
    Button,
    Icon,
    Link,
    Segment,
    Segments,
    ShareBar,
    Spinner,
    StatusLine,
    Table,
  ],
  templateUrl: './home.html',
  styleUrl: './home.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class HomePage {
  private readonly api = inject(Api);
  protected readonly waiting = inject(Waiting);
  protected readonly results = inject(CondenseResults);
  protected readonly total = total;
  protected readonly progressParts = progressParts;
  protected readonly since = since;
  protected readonly iconRenew = iconRenew;
  protected readonly iconSend = iconSend;

  protected readonly filter = signal<Filter>('all');

  protected embeddingText(backlog: EmbeddingBacklog): string {
    switch (backlog.status) {
      case 'indexing':
        return 'werden gerade eingebettet';
      case 'failed':
        return 'nicht eingebettet: das Einlesen ist fehlgeschlagen';
      default:
        return backlog.window_start ? 'warten auf das Zeitfenster' : 'warten auf das Einbetten';
    }
  }
  protected readonly answer = signal('');
  protected readonly sending = signal(false);
  protected readonly sendError = signal(false);

  protected readonly data = this.waiting.data;

  protected readonly questions = computed(() => this.data()?.waiting ?? []);
  protected readonly failed = computed(() => this.data()?.failed ?? []);
  protected readonly uncondensed = this.waiting.uncondensed;

  /** The question answered right here: the oldest one. */
  protected readonly first = computed<WaitingQuestion | undefined>(() => this.questions()[0]);

  protected readonly headline = computed(() => {
    const count = this.waiting.count();
    if (count === 0) {
      return 'Nichts wartet auf dich';
    }
    return count === 1 ? '1 Sache wartet auf dich' : `${count} Dinge warten auf dich`;
  });

  protected readonly busyProjects = computed(() =>
    (this.data()?.projects ?? []).filter((p) => this.hasWork(p)),
  );

  protected readonly restingProjects = computed(() =>
    (this.data()?.projects ?? []).filter((p) => !this.hasWork(p)),
  );

  protected readonly activeAgents = computed(
    () => new Set((this.data()?.active ?? []).map((a) => a.session ?? a.client)).size,
  );

  protected readonly workedToday = computed(() => {
    const seconds = this.data()?.today.worked_seconds ?? 0;
    const minutes = Math.round(seconds / 60);
    return `${Math.floor(minutes / 60)}:${String(minutes % 60).padStart(2, '0')}`;
  });

  /** The chosen filter, or all once nothing is left under it. */
  protected readonly shownFilter = computed<Filter>(() => {
    const filter = this.filter();
    const left = {
      all: 1,
      questions: this.questions().length,
      failed: this.failed().length,
      condense: this.uncondensed().length,
    }[filter];
    return left > 0 ? filter : 'all';
  });

  protected show(kind: Exclude<Filter, 'all'>): boolean {
    return this.shownFilter() === 'all' || this.shownFilter() === kind;
  }

  protected activeIn(project: string): ActiveTask[] {
    return (this.data()?.active ?? []).filter((a) => a.project === project);
  }

  protected waitingIn(project: string, kind: 'questions' | 'failed'): number {
    const list = kind === 'questions' ? this.questions() : this.failed();
    return list.filter((t) => t.project === project).length;
  }

  private hasWork(project: ProjectOverview): boolean {
    return (
      project.task_lists.length > 0 ||
      project.uncondensed_sessions > 0 ||
      this.activeIn(project.name).length > 0 ||
      this.waitingIn(project.name, 'questions') + this.waitingIn(project.name, 'failed') > 0
    );
  }

  protected async send(question: WaitingQuestion): Promise<void> {
    const text = this.answer().trim();
    if (!text || this.sending()) {
      return;
    }
    this.sending.set(true);
    this.sendError.set(false);
    try {
      await this.api.answerTask(question.project, question.list, question.ref, text);
      this.answer.set('');
      this.waiting.reload();
    } catch {
      this.sendError.set(true);
    } finally {
      this.sending.set(false);
    }
  }

  protected onKey(event: KeyboardEvent, question: WaitingQuestion): void {
    if (event.key === 'Enter' && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      void this.send(question);
    }
  }

}
