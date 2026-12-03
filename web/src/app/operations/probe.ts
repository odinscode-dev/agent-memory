import { ChangeDetectionStrategy, Component, computed, inject, input, resource, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { RouterLink } from '@angular/router';
import { Alert, Badge, Button, FormField, Input, Link, NumericCell, Spinner, Table } from '@odinscode/carbide-ng-core';
import { Api, type ProbeHit } from '../api';
import { KIND_LABEL } from '../entries/labels';

type ProbeRow = { readonly hit: ProbeHit; readonly found: boolean } | { readonly threshold: number };

@Component({
  selector: 'am-probe',
  imports: [FormsModule, RouterLink, Alert, Badge, Button, FormField, Input, Link, NumericCell, Spinner, Table],
  templateUrl: './probe.html',
  styleUrl: './operations.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ProbePage {
  private readonly api = inject(Api);
  protected readonly kindLabel = KIND_LABEL;

  readonly project = input.required<string>();
  protected readonly text = signal('');
  private readonly asked = signal<{ project: string; query: string } | null>(null);

  protected readonly probe = resource({
    params: () => {
      const asked = this.asked();
      return asked?.project === this.project() ? asked : undefined;
    },
    loader: ({ params }) => this.api.probe(params.project, params.query),
  });

  /** Hits by distance, with a row for the threshold where the distances cross it. */
  protected readonly rows = computed<ProbeRow[]>(() => {
    const probe = this.probe.value();
    if (!probe) {
      return [];
    }
    const rows: ProbeRow[] = [];
    let drawn = false;
    for (const hit of probe.hits) {
      if (!drawn && hit.distance > probe.max_distance) {
        rows.push({ threshold: probe.max_distance });
        drawn = true;
      }
      rows.push({ hit, found: hit.distance <= probe.max_distance || hit.words });
    }
    if (!drawn) {
      rows.push({ threshold: probe.max_distance });
    }
    return rows;
  });

  protected readonly found = computed(() => this.rows().filter((r) => 'hit' in r && r.found).length);

  protected run(): void {
    if (this.text().trim()) {
      this.asked.set({ project: this.project(), query: this.text().trim() });
    }
  }

  protected width(distance: number): string {
    return `${Math.min(100, (distance / 1.2) * 100).toFixed(1)}%`;
  }

  protected isThreshold(row: ProbeRow): row is { readonly threshold: number } {
    return 'threshold' in row;
  }

  protected hitOf(row: ProbeRow): { readonly hit: ProbeHit; readonly found: boolean } {
    return row as { readonly hit: ProbeHit; readonly found: boolean };
  }
}
