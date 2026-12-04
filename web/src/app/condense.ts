import { ChangeDetectionStrategy, Component, DestroyRef, computed, inject, input, output, signal } from '@angular/core';
import { Badge, type BadgeStatus, Button, type ButtonVariant } from '@odinscode/carbide-ng-core';
import { Icon, iconCopy, iconRenew } from '@odinscode/carbide-ng-icons';
import { Api, type CondenseRequest } from './api';

/** How often a started request is looked at. */
const POLL_MS = 2000;
/** After this long without being started, the page explains how to set the link handler up. */
const HINT_AFTER_MS = 15000;

const STATUS_TEXT: Record<CondenseRequest['status'], string> = {
  waiting: 'wartet auf deinen Rechner',
  running: 'Haiku verdichtet …',
  done: 'fertig',
  failed: 'gescheitert',
  expired: 'nicht gestartet',
};

/**
 * Button that asks the server for a condense request and hands it to the CLI on this machine
 * through an `agent-memory://` link, then follows the request until it ends.
 */
@Component({
  selector: 'am-condense',
  imports: [Badge, Button, Icon],
  template: `
    <div class="condense">
      <button [cngButton]="variant()" type="button" [disabled]="busy()" (click)="start()">
        <cng-icon [icon]="iconRenew" />
        {{ label() }}
      </button>
      @if (request(); as r) {
        <span class="state" role="status">
          <cng-badge [status]="badge()">{{ statusText[r.status] }}</cng-badge>
          @if (r.status === 'done') {
            <span class="am-small">{{ r.sessions }} {{ r.sessions === 1 ? 'Sitzung' : 'Sitzungen' }}, {{ r.entries }} {{ r.entries === 1 ? 'Eintrag' : 'Einträge' }}</span>
          }
          @if (r.status === 'done' && r.note) {
            <span class="am-small note">{{ r.note }}</span>
          }
          @if (r.status === 'failed' && r.error) {
            <span class="am-small error">{{ r.error }}</span>
          }
        </span>
      }
      @if (error(); as e) {
        <span class="am-small error" role="alert">{{ e }}</span>
      }
    </div>
    @if (hint()) {
      <p class="hint am-small">
        Startet nichts? Auf diesem Rechner einmal <code>agent-memory setup url-handler</code> ausführen
        und erneut klicken, oder im Terminal:
        <code>{{ command() }}</code>
        <button cngButton="ghost" type="button" (click)="copy()">
          <cng-icon [icon]="iconCopy" />{{ copied() ? 'Kopiert' : 'Kopieren' }}
        </button>
      </p>
    }
  `,
  styles: `
    :host { display: block; }
    .condense { display: flex; flex-wrap: wrap; align-items: center; gap: var(--cng-space-3); }
    .state { display: inline-flex; align-items: center; gap: var(--cng-space-2); }
    .error { color: var(--cng-status-negative-fg); }
    .note { color: var(--cng-text-secondary); white-space: pre-line; }
    .hint { margin: var(--cng-space-2) 0 0; color: var(--cng-text-secondary); }
    .hint code { overflow-wrap: anywhere; }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class CondenseButton {
  private readonly api = inject(Api);
  /** The project to condense; none condenses every project with sessions to condense. */
  readonly project = input<string | null>(null);
  /** Condense only this session of the project. */
  readonly session = input<string | null>(null);
  readonly label = input('Verdichten');
  readonly variant = input<ButtonVariant>('secondary');
  /** The request ended, done or not. */
  readonly finished = output<CondenseRequest>();

  protected readonly iconRenew = iconRenew;
  protected readonly iconCopy = iconCopy;
  protected readonly statusText = STATUS_TEXT;
  protected readonly request = signal<CondenseRequest | null>(null);
  protected readonly error = signal<string | null>(null);
  protected readonly hint = signal(false);
  protected readonly copied = signal(false);
  protected readonly busy = computed(() => {
    const status = this.request()?.status;
    return status === 'waiting' || status === 'running';
  });
  protected readonly badge = computed<BadgeStatus>(() => {
    switch (this.request()?.status) {
      case 'done':
        return 'positive';
      case 'failed':
        return 'negative';
      case 'expired':
        return 'neutral';
      default:
        return 'info';
    }
  });
  protected readonly command = computed(() => `agent-memory condense --request ${this.request()?.id ?? ''}`);

  private timer: ReturnType<typeof setInterval> | null = null;
  private hintTimer: ReturnType<typeof setTimeout> | null = null;

  constructor() {
    inject(DestroyRef).onDestroy(() => this.stop());
  }

  protected async start(): Promise<void> {
    this.stop();
    this.error.set(null);
    this.hint.set(false);
    this.copied.set(false);
    try {
      const request = await this.api.requestCondense(this.project(), this.session());
      this.request.set(request);
      window.location.assign(`agent-memory://condense?request=${encodeURIComponent(request.id)}`);
      this.timer = setInterval(() => void this.poll(), POLL_MS);
      this.hintTimer = setTimeout(() => {
        if (this.request()?.status === 'waiting') {
          this.hint.set(true);
        }
      }, HINT_AFTER_MS);
    } catch {
      this.error.set('Der Auftrag ließ sich nicht anlegen.');
    }
  }

  protected async copy(): Promise<void> {
    try {
      await navigator.clipboard.writeText(this.command());
      this.copied.set(true);
    } catch {
      this.copied.set(false);
    }
  }

  private async poll(): Promise<void> {
    const current = this.request();
    if (!current) {
      return;
    }
    try {
      const request = await this.api.condenseRequest(current.id);
      this.request.set(request);
      if (request.status !== 'waiting') {
        this.hint.set(false);
      }
      if (request.status !== 'waiting' && request.status !== 'running') {
        this.stop();
        this.finished.emit(request);
      }
    } catch {
      this.error.set('Der Stand des Auftrags ließ sich nicht abrufen.');
    }
  }

  private stop(): void {
    if (this.timer) {
      clearInterval(this.timer);
      this.timer = null;
    }
    if (this.hintTimer) {
      clearTimeout(this.hintTimer);
      this.hintTimer = null;
    }
  }
}
