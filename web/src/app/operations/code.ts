import { DatePipe } from '@angular/common';
import {
  ChangeDetectionStrategy,
  Component,
  computed,
  inject,
  input,
  resource,
  signal,
  viewChild,
} from '@angular/core';
import { FormsModule } from '@angular/forms';
import { RouterLink } from '@angular/router';
import { Alert, Badge, Button, Empty, Input, Link, Segment, Segments, Spinner, Tag } from '@odinscode/carbide-ng-core';
import { GraphChart, type GraphCategory, type GraphLink, type GraphNode } from '@odinscode/carbide-ng-core/graph';
import { Icon, iconFitToScreen, iconSearch, iconZoomIn, iconZoomOut } from '@odinscode/carbide-ng-icons';
import { Api, type CodeNode } from '../api';
import { KIND_LABEL } from '../entries/labels';

type Focus = 'neighbors' | 'two' | 'impact';

const KIND_NAMES: Record<string, string> = {
  file: 'Datei',
  class: 'Klasse',
  function: 'Funktion',
  concept: 'Konzept',
  symbol: 'Symbol',
};
const DRAWN_KINDS = ['file', 'class', 'function', 'concept'];
const LISTED = 6;

export function kindName(kind: string): string {
  return KIND_NAMES[kind] ?? kind;
}

import { reloadEvery } from '../waiting';
@Component({
  selector: 'am-code',
  imports: [Empty, 
    DatePipe,
    FormsModule,
    RouterLink,
    Alert,
    Badge,
    Button,
    GraphChart,
    Icon,
    Input,
    Link,
    Segment,
    Segments,
    Spinner,
    Tag,
  ],
  templateUrl: './code.html',
  styleUrl: './code.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class CodePage {
  private readonly api = inject(Api);
  readonly project = input.required<string>();

  protected readonly icons = { search: iconSearch, zoomIn: iconZoomIn, zoomOut: iconZoomOut, fit: iconFitToScreen };
  protected readonly kindName = kindName;
  protected readonly entryKind = KIND_LABEL;
  protected readonly listed = LISTED;

  private readonly chart = viewChild<GraphChart>('chart');

  protected readonly text = signal('');
  protected readonly query = signal('');
  protected readonly symbols = signal(false);
  protected readonly focus = signal<Focus>('neighbors');
  protected readonly selected = signal<string | undefined>(undefined);
  protected readonly settled = signal(false);
  protected readonly hiddenKinds = signal<readonly string[]>([]);

  protected readonly status = resource({
    params: () => ({ project: this.project() }),
    loader: ({ params }) => this.api.graph(params.project),
  });
  private readonly reloadsStatus = reloadEvery(this.status);

  protected readonly map = resource({
    params: () =>
      this.status.value() ? { project: this.project(), symbols: this.symbols() } : undefined,
    loader: ({ params }) =>
      this.api.graphMap(params.project, {
        kinds: params.symbols ? [...DRAWN_KINDS, 'symbol'] : DRAWN_KINDS,
      }),
  });

  protected readonly hits = resource({
    params: () => (this.query() ? { project: this.project(), query: this.query() } : undefined),
    loader: ({ params }) => this.api.codeSearch(params.project, params.query),
  });

  protected readonly neighbors = resource({
    params: () => {
      const node = this.selected();
      return node ? { project: this.project(), node } : undefined;
    },
    loader: ({ params }) => this.api.codeNeighbors(params.project, params.node),
  });

  protected readonly impact = resource({
    params: () => {
      const node = this.selected();
      return node ? { project: this.project(), node } : undefined;
    },
    loader: ({ params }) => this.api.codeImpact(params.project, params.node, 3),
  });

  protected readonly file = resource({
    params: () => {
      const path = this.node()?.source_file;
      return path ? { project: this.project(), path } : undefined;
    },
    loader: ({ params }) => this.api.codeFile(params.project, params.path),
  });

  protected readonly node = computed<CodeNode | undefined>(() =>
    this.neighbors.hasValue() ? this.neighbors.value()?.node : undefined,
  );

  protected readonly drawn = computed(() => (this.map.hasValue() ? this.map.value() : undefined));

  protected readonly nodes = computed<GraphNode[]>(() =>
    (this.drawn()?.nodes ?? []).map((n) => ({ id: n.id, name: n.label, category: kindName(n.kind) })),
  );

  protected readonly links = computed<GraphLink[]>(() =>
    (this.drawn()?.edges ?? []).map((e) => ({ source: e.source, target: e.target })),
  );

  protected readonly categories = computed<GraphCategory[]>(() => {
    const present = new Set((this.drawn()?.nodes ?? []).map((n) => n.kind));
    return [...DRAWN_KINDS, 'symbol'].filter((k) => present.has(k)).map((k) => ({ name: kindName(k) }));
  });

  protected readonly kindCounts = computed(() => {
    const counts = new Map<string, number>();
    for (const n of this.drawn()?.nodes ?? []) {
      counts.set(n.kind, (counts.get(n.kind) ?? 0) + 1);
    }
    return counts;
  });

  private readonly drawnIds = computed(() => new Set((this.drawn()?.nodes ?? []).map((n) => n.id)));

  protected readonly highlight = computed<string[]>(() => {
    if (this.focus() === 'impact' && this.impact.hasValue()) {
      return (this.impact.value()?.dependents ?? []).map((d) => d.node.id).filter((id) => this.drawnIds().has(id));
    }
    if (this.query() && this.hits.hasValue()) {
      return (this.hits.value() ?? []).map((h) => h.node.id).filter((id) => this.drawnIds().has(id));
    }
    return [];
  });

  protected readonly depth = computed(() => (this.focus() === 'two' ? 2 : this.focus() === 'impact' ? 0 : 1));

  protected readonly uses = computed(() =>
    (this.neighbors.value()?.neighbors ?? []).filter((n) => n.outgoing),
  );
  protected readonly usedBy = computed(() =>
    (this.neighbors.value()?.neighbors ?? []).filter((n) => !n.outgoing),
  );

  protected search(): void {
    this.query.set(this.text().trim());
  }

  protected clearSearch(): void {
    this.text.set('');
    this.query.set('');
  }

  protected pick(id: string): void {
    this.selected.set(id);
    if (this.drawnIds().has(id)) {
      this.chart()?.reveal(id);
    }
  }

  protected zoom(factor: number): void {
    this.chart()?.zoom(factor);
  }

  protected fit(): void {
    this.chart()?.fit();
  }

  protected toggleSymbols(on: boolean): void {
    this.settled.set(false);
    this.symbols.set(on);
  }

  protected where(node: CodeNode): string {
    const line = node.source_location?.replace(/^L/, '');
    return [node.source_file, line ? `Zeile ${line}` : ''].filter(Boolean).join(' · ');
  }

  protected kindOf(name: string): string {
    return Object.entries(KIND_NAMES).find(([, label]) => label === name)?.[0] ?? name;
  }

  protected short(file: string | null): string {
    return file?.split('/').slice(-1)[0] ?? '';
  }
}
