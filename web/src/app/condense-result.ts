import { ChangeDetectionStrategy, Component, Injectable, computed, inject, input, signal } from '@angular/core';
import { Badge, type BadgeStatus, Button } from '@odinscode/carbide-ng-core';
import type { CondenseRequest } from './api';
import { Waiting } from './waiting';

/** How long the outcome of a finished request stays on the page. */
const SHOWN_FOR_MS = 60 * 60 * 1000;
const DISMISSED_KEY = 'am-condense-dismissed';

function dismissedIds(): string[] {
  try {
    const stored: unknown = JSON.parse(localStorage.getItem(DISMISSED_KEY) ?? '[]');
    return Array.isArray(stored) ? stored.filter((id): id is string => typeof id === 'string') : [];
  } catch {
    return [];
  }
}

/** The latest finished condense requests worth showing, shared by the pages. */
@Injectable({ providedIn: 'root' })
export class CondenseResults {
  private readonly waiting = inject(Waiting);
  private readonly dismissed = signal(dismissedIds());

  /** The latest finished request for the project (or for every project), if still shown. */
  latest(project: string | null): CondenseRequest | null {
    const latest = (this.waiting.data()?.condense ?? []).find(
      (r) => r.finished_at !== null && (project === null || r.project === null || r.project === project),
    );
    if (!latest?.finished_at || this.dismissed().includes(latest.id)) {
      return null;
    }
    return Date.now() - new Date(latest.finished_at).getTime() < SHOWN_FOR_MS ? latest : null;
  }

  dismiss(request: CondenseRequest): void {
    const ids = [request.id, ...this.dismissed()].slice(0, 20);
    this.dismissed.set(ids);
    try {
      localStorage.setItem(DISMISSED_KEY, JSON.stringify(ids));
    } catch {
      // Without storage the outcome is only hidden until the page is loaded again.
    }
  }
}

/**
 * The outcome of the latest finished condense request, so that it can still be read after the
 * button that started it is gone. It disappears when dismissed or after an hour.
 */
@Component({
  selector: 'am-condense-result',
  imports: [Badge, Button],
  template: `
    @if (shown(); as r) {
      <div class="result" role="status">
        <cng-badge [status]="badge(r)">{{ title(r) }}</cng-badge>
        <span class="text">
          @if (r.status === 'done') {
            {{ r.sessions }} {{ r.sessions === 1 ? 'Sitzung' : 'Sitzungen' }} verdichtet, {{ r.entries }}
            {{ r.entries === 1 ? 'Eintrag' : 'Einträge' }} gespeichert{{ r.session ? ' (Sitzung ' + r.session.slice(0, 8) + ')' : r.project ? '' : ' (alle Projekte)' }}.
            @if (r.note) {
              <span class="note">{{ r.note }}</span>
            }
          } @else if (r.status === 'failed') {
            {{ r.error || 'Ohne Angabe von Gründen.' }}
          } @else {
            Der Auftrag wurde auf keinem Rechner gestartet.
          }
        </span>
        <button cngButton="ghost" type="button" (click)="dismiss(r)">Ausblenden</button>
      </div>
    }
  `,
  styles: `
    :host { display: block; }
    .result {
      display: flex;
      flex-wrap: wrap;
      align-items: baseline;
      gap: var(--cng-space-2) var(--cng-space-3);
      font-size: var(--cng-fs-small);
    }
    .text { flex: 1 1 20rem; color: var(--cng-text-secondary); }
    .note { display: block; white-space: pre-line; margin-top: var(--cng-space-1); }
  `,
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class CondenseResult {
  private readonly results = inject(CondenseResults);
  /** Only requests for this project or for every project; none shows all. */
  readonly project = input<string | null>(null);

  protected readonly shown = computed(() => this.results.latest(this.project()));

  protected badge(request: CondenseRequest): BadgeStatus {
    return request.status === 'done' ? 'positive' : request.status === 'failed' ? 'negative' : 'neutral';
  }

  protected title(request: CondenseRequest): string {
    return request.status === 'done'
      ? 'Verdichten fertig'
      : request.status === 'failed'
        ? 'Verdichten gescheitert'
        : 'Verdichten nicht gestartet';
  }

  protected dismiss(request: CondenseRequest): void {
    this.results.dismiss(request);
  }
}
