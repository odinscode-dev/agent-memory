import { computed, DestroyRef, Injectable, inject, resource } from '@angular/core';
import type { ShellAlert } from '@odinscode/carbide-ng-shell';
import { Api, type Overview } from './api';
import { Auth } from './auth';

const REFRESH_MS = 60_000;

/** Reloads a resource every minute while the page or service that called it lives. */
export function reloadEvery(target: { reload(): unknown }, ms = REFRESH_MS): void {
  const timer = setInterval(() => target.reload(), ms);
  inject(DestroyRef).onDestroy(() => clearInterval(timer));
}

/** What waits for the user, shared by the overview, the alert bar and the navigation counts. */
@Injectable({ providedIn: 'root' })
export class Waiting {
  private readonly api = inject(Api);
  private readonly auth = inject(Auth);

  readonly overview = resource({
    params: () => this.auth.client() ?? undefined,
    loader: () => this.api.overview(),
  });

  /** The last loaded overview, kept while a refresh runs. */
  readonly data = computed<Overview | undefined>(() =>
    this.overview.hasValue() ? this.overview.value() : undefined,
  );

  readonly uncondensed = computed(() =>
    (this.data()?.projects ?? []).filter((p) => p.uncondensed_sessions > 0),
  );

  /** Questions, failed tasks and projects to condense. */
  readonly count = computed(() => {
    const data = this.data();
    return data ? data.waiting.length + data.failed.length + this.uncondensed().length : 0;
  });

  readonly checkedAt = computed(() => (this.data() ? new Date() : null));

  readonly alerts = computed<ShellAlert[] | null>(() => {
    const data = this.data();
    if (!data) {
      return null;
    }
    const alerts: ShellAlert[] = [];
    for (const task of data.failed) {
      alerts.push({
        id: `failed:${task.project}:${task.list}:${task.ref}`,
        severity: 'alarm',
        time: new Date(task.since),
        source: `${task.project} · ${task.ref}`,
        text: `Gescheitert: ${task.title}. ${task.question}`,
        link: ['/projects', task.project, 'lists', task.list],
        linkLabel: 'Ansehen',
      });
    }
    for (const question of data.waiting) {
      alerts.push({
        id: `question:${question.project}:${question.list}:${question.ref}`,
        severity: 'warning',
        time: new Date(question.since),
        source: `${question.project} · ${question.ref}`,
        text: question.question,
        link: ['/projects', question.project, 'lists', question.list],
        linkLabel: 'Antworten',
      });
    }
    for (const project of this.uncondensed()) {
      alerts.push({
        id: `condense:${project.name}`,
        severity: 'notice',
        time: new Date(project.last_activity ?? Date.now()),
        source: project.name,
        text:
          project.uncondensed_sessions === 1
            ? '1 nicht verdichtete Sitzung'
            : `${project.uncondensed_sessions} nicht verdichtete Sitzungen`,
        link: ['/projects', project.name, 'sessions'],
        linkLabel: 'Sitzungen',
      });
    }
    return alerts;
  });

  /** Waiting things of one project: questions and failed tasks. */
  countFor(project: string): number {
    const data = this.data();
    if (!data) {
      return 0;
    }
    return [...data.waiting, ...data.failed].filter((t) => t.project === project).length;
  }

  constructor() {
    reloadEvery(this.overview);
  }

  reload(): void {
    this.overview.reload();
  }
}
