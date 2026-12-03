import { DatePipe } from '@angular/common';
import { ChangeDetectionStrategy, Component, computed, inject, input, resource, signal } from '@angular/core';
import { Alert, Badge, Button, NumericCell, Spinner, Table } from '@odinscode/carbide-ng-core';
import { Api, type SessionInfo } from '../api';
import { CondenseButton } from '../condense';
import { CondenseResult } from '../condense-result';
import { Waiting } from '../waiting';

@Component({
  selector: 'am-sessions',
  imports: [CondenseButton, CondenseResult, DatePipe, Alert, Badge, Button, NumericCell, Spinner, Table],
  templateUrl: './sessions.html',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class SessionsPage {
  private readonly api = inject(Api);
  readonly project = input.required<string>();

  protected readonly sessions = resource({
    params: () => ({ project: this.project() }),
    loader: ({ params }) => this.api.sessions(params.project),
  });
  private readonly overview = inject(Waiting);
  protected readonly shown = computed(() => this.sessions.value()?.length ?? 0);
  /** Sessions to condense in the whole project, not only among the ones listed. */
  protected readonly waiting = computed(() => {
    const project = this.overview.data()?.projects.find((p) => p.name === this.project());
    return project?.uncondensed_sessions ?? (this.sessions.value() ?? []).filter((s) => s.needs_condensing).length;
  });
  protected readonly discarding = signal<string | null>(null);
  protected readonly discardError = signal<string | null>(null);

  protected async discard(session: SessionInfo): Promise<void> {
    this.discarding.set(session.id);
    this.discardError.set(null);
    try {
      await this.api.discardSession(session.id);
      this.condensed();
    } catch {
      this.discardError.set('Die Sitzung ließ sich nicht verwerfen.');
    } finally {
      this.discarding.set(null);
    }
  }

  protected condensed(): void {
    this.sessions.reload();
    this.overview.reload();
  }

  protected minutes(session: SessionInfo): number | null {
    if (!session.ended_at) {
      return null;
    }
    return Math.round((new Date(session.ended_at).getTime() - new Date(session.started_at).getTime()) / 60000);
  }

  protected kib(bytes: number): string {
    return (bytes / 1024).toLocaleString('de-DE', { maximumFractionDigits: 0 });
  }
}
