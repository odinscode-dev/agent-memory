import { HttpErrorResponse } from '@angular/common/http';
import { ChangeDetectionStrategy, Component, computed, inject, input, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { Router, RouterLink } from '@angular/router';
import { Alert, Button, FormField, Input, Link, Textarea } from '@odinscode/carbide-ng-core';
import { Api, type NewTask } from '../api';

/**
 * Parses the task lines: one task per line, `REF Title` when the line starts with a ticket-like
 * reference, criteria as following lines that start with `- `.
 */
export function parseTasks(text: string): NewTask[] {
  const tasks: { ref?: string; title: string; criteria: string[] }[] = [];
  for (const raw of text.split('\n')) {
    const line = raw.trim();
    if (!line) {
      continue;
    }
    if (line.startsWith('- ') && tasks.length > 0) {
      tasks[tasks.length - 1].criteria.push(line.slice(2).trim());
      continue;
    }
    const match = /^([A-Za-z][A-Za-z0-9]*-\d+)\s+(.+)$/.exec(line);
    tasks.push(match ? { ref: match[1], title: match[2], criteria: [] } : { title: line, criteria: [] });
  }
  return tasks;
}

@Component({
  selector: 'am-new-list',
  imports: [FormsModule, RouterLink, Alert, Button, FormField, Input, Link, Textarea],
  templateUrl: './new-list.html',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class NewListPage {
  private readonly api = inject(Api);
  private readonly router = inject(Router);
  readonly project = input.required<string>();

  protected readonly name = signal('');
  protected readonly title = signal('');
  protected readonly description = signal('');
  protected readonly rules = signal('');
  protected readonly autopilot = signal(true);
  protected readonly taskText = signal('');
  protected readonly busy = signal(false);
  protected readonly error = signal<string | null>(null);

  protected readonly tasks = computed(() => parseTasks(this.taskText()));
  protected readonly nameValid = computed(
    () => /^[a-z0-9][a-z0-9._-]*$/.test(this.name()) && this.name() !== 'new',
  );
  protected readonly canSave = computed(
    () => this.nameValid() && this.title().trim() !== '' && this.tasks().length > 0 && !this.busy(),
  );

  protected async save(): Promise<void> {
    if (!this.canSave()) {
      return;
    }
    this.busy.set(true);
    this.error.set(null);
    try {
      const list = await this.api.createTaskList({
        project: this.project(),
        name: this.name(),
        title: this.title().trim(),
        description: this.description().trim(),
        rules: this.rules().trim(),
        autopilot: this.autopilot(),
        tasks: this.tasks(),
      });
      await this.router.navigate(['/projects', this.project(), 'lists', list.summary.name]);
    } catch (error) {
      const message = error instanceof HttpErrorResponse && typeof error.error?.error === 'string' ? error.error.error : null;
      this.error.set(message ?? 'Die Liste ließ sich nicht anlegen.');
    } finally {
      this.busy.set(false);
    }
  }
}
