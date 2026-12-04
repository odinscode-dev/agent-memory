import { DatePipe } from '@angular/common';
import { ChangeDetectionStrategy, Component, computed, inject, input, resource, signal } from '@angular/core';
import { Alert, Badge, Button, Modal, ModalFooter, NumericCell, Spinner, Table } from '@odinscode/carbide-ng-core';
import { Api, type SessionInfo } from '../api';
import { CondenseButton } from '../condense';
import { CondenseResult } from '../condense-result';
import { Waiting } from '../waiting';

@Component({
  selector: 'am-sessions',
  imports: [CondenseButton, CondenseResult, DatePipe, Alert, Badge, Button, Modal, ModalFooter, NumericCell, Spinner, Table],
  templateUrl: './sessions.html',
  styles: `
    .actions { display: flex; flex-wrap: wrap; align-items: center; gap: var(--cng-space-2); }
  `,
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
  /** The session whose discarding waits for confirmation. */
  protected readonly toDiscard = signal<SessionInfo | null>(null);
  protected readonly confirmOpen = computed(() => this.toDiscard() !== null);
  /** The session a change is being sent for. */
  protected readonly changing = signal<string | null>(null);
  protected readonly changeError = signal<string | null>(null);

  protected askDiscard(session: SessionInfo): void {
    this.changeError.set(null);
    this.toDiscard.set(session);
  }

  protected confirmClosed(open: boolean): void {
    if (!open) {
      this.toDiscard.set(null);
    }
  }

  protected async discard(): Promise<void> {
    const session = this.toDiscard();
    this.toDiscard.set(null);
    if (!session) {
      return;
    }
    await this.change(session, () => this.api.discardSession(session.id), 'Die Sitzung ließ sich nicht verwerfen.');
  }

  protected async restore(session: SessionInfo): Promise<void> {
    await this.change(session, () => this.api.restoreSession(session.id), 'Die Sitzung ließ sich nicht zurückholen.');
  }

  private async change(session: SessionInfo, send: () => Promise<void>, failure: string): Promise<void> {
    this.changing.set(session.id);
    this.changeError.set(null);
    try {
      await send();
      this.condensed();
    } catch {
      this.changeError.set(failure);
    } finally {
      this.changing.set(null);
    }
  }

  protected short(session: SessionInfo): string {
    return session.id.slice(0, 8);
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
