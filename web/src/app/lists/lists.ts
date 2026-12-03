import { DatePipe } from '@angular/common';
import { ChangeDetectionStrategy, Component, inject, input, resource, signal } from '@angular/core';
import { RouterLink } from '@angular/router';
import { Alert, Badge, Button, Link, NumericCell, Spinner, Table } from '@odinscode/carbide-ng-core';
import { Api, total } from '../api';

@Component({
  selector: 'am-lists',
  imports: [DatePipe, RouterLink, Alert, Badge, Button, Link, NumericCell, Spinner, Table],
  templateUrl: './lists.html',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ListsPage {
  private readonly api = inject(Api);
  readonly project = input.required<string>();
  protected readonly showClosed = signal(false);
  protected readonly total = total;

  protected readonly lists = resource({
    params: () => ({ project: this.project(), closed: this.showClosed() }),
    loader: ({ params }) => this.api.taskLists(params.project, params.closed),
  });
}
