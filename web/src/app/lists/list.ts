import { DatePipe, formatDate } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  computed,
  effect,
  inject,
  input,
  resource,
  signal,
} from '@angular/core';
import { FormsModule } from '@angular/forms';
import { RouterLink } from '@angular/router';
import { Alert, Badge, Button, FormField, Input, Link, Meter, Spinner, Textarea } from '@odinscode/carbide-ng-core';
import { Api, bookedMinutes, type Task, total } from '../api';
import { LOG_LABEL, STATUS_BADGE, STATUS_LABEL } from './status';

import { reloadEvery } from '../waiting';
@Component({
  selector: 'am-list',
  imports: [DatePipe, FormsModule, RouterLink, Alert, Badge, Button, FormField, Input, Link, Meter, Spinner, Textarea],
  templateUrl: './list.html',
  styleUrl: './list.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ListPage {
  private readonly api = inject(Api);
  readonly project = input.required<string>();
  readonly list = input.required<string>();

  protected readonly statusLabel = STATUS_LABEL;
  protected readonly statusBadge = STATUS_BADGE;
  protected readonly logLabel = LOG_LABEL;
  protected readonly total = total;

  protected readonly detail = resource({
    params: () => ({ project: this.project(), list: this.list() }),
    loader: ({ params }) => this.api.taskList(params.project, params.list),
  });
  private readonly reloadsDetail = reloadEvery(this.detail);

  protected readonly workedSeconds = computed(() =>
    (this.detail.value()?.tasks ?? []).reduce((sum, task) => sum + task.worked_seconds, 0),
  );

  /** Answers being typed, per task ref. */
  protected readonly drafts = signal<Record<string, string>>({});
  protected readonly busy = signal<string | null>(null);
  protected readonly error = signal<string | null>(null);
  protected readonly confirmClose = signal(false);
  /** Title, description and rules while they are being edited. */
  protected readonly texts = signal<{ title: string; description: string; rules: string } | null>(null);

  constructor() {
    let scrolled = false;
    effect(() => {
      if (!scrolled && this.detail.value() && location.hash) {
        scrolled = true;
        const id = decodeURIComponent(location.hash.slice(1));
        queueMicrotask(() => document.getElementById(`task-${id}`)?.scrollIntoView({ block: 'center' }));
      }
    });
  }

  /** Dependencies, holder, times and worked minutes of a task, as one line. */
  protected meta(task: Task): string {
    const at = (value: string) => formatDate(value, 'dd.MM. HH:mm', 'de-DE');
    const parts: string[] = [];
    if (task.depends_on.length) {
      parts.push(`nach ${task.depends_on.join(', ')}`);
    }
    if (task.claimed_by && task.status === 'in_progress') {
      parts.push(`gehalten von ${task.claimed_by}`);
    }
    if (task.started_at) {
      parts.push(`begonnen ${at(task.started_at)}`);
    }
    if (task.finished_at && (task.status === 'done' || task.status === 'failed')) {
      parts.push(`beendet ${at(task.finished_at)}`);
    }
    if (task.worked_seconds > 0 || task.status === 'done') {
      parts.push(
        `gearbeitet ${this.minutes(task.worked_seconds)} min, zu buchen ${bookedMinutes(task.worked_seconds)} min`,
      );
    }
    return parts.join(' · ');
  }

  protected minutes(seconds: number): number {
    return Math.round(seconds / 60);
  }

  protected draft(ref: string): string {
    return this.drafts()[ref] ?? '';
  }

  protected setDraft(ref: string, value: string): void {
    this.drafts.update((drafts) => ({ ...drafts, [ref]: value }));
  }

  protected async answer(task: Task): Promise<void> {
    const text = this.draft(task.ref).trim();
    if (!text) {
      return;
    }
    await this.run(task.ref, async () => {
      await this.api.answerTask(this.project(), this.list(), task.ref, text);
      this.setDraft(task.ref, '');
    });
  }

  protected async saveTexts(): Promise<void> {
    const texts = this.texts();
    if (!texts || !texts.title.trim()) {
      return;
    }
    await this.run('texts', async () => {
      await this.api.updateTaskList(this.project(), this.list(), texts);
      this.texts.set(null);
    });
  }

  protected async close(): Promise<void> {
    await this.run('close', async () => {
      await this.api.closeTaskList(this.project(), this.list());
      this.confirmClose.set(false);
    });
  }

  private async run(what: string, action: () => Promise<void>): Promise<void> {
    this.busy.set(what);
    this.error.set(null);
    try {
      await action();
      this.detail.reload();
    } catch {
      this.error.set('Das hat nicht geklappt. Bitte erneut versuchen.');
    } finally {
      this.busy.set(null);
    }
  }
}
