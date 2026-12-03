import { DatePipe } from '@angular/common';
import { ChangeDetectionStrategy, Component, inject, resource } from '@angular/core';
import { Alert, NumericCell, Spinner, Table } from '@odinscode/carbide-ng-core';
import { Api } from '../api';
import { Auth } from '../auth';

@Component({
  selector: 'am-clients',
  imports: [DatePipe, Alert, NumericCell, Spinner, Table],
  templateUrl: './clients.html',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class ClientsPage {
  private readonly api = inject(Api);
  protected readonly auth = inject(Auth);
  protected readonly clients = resource({ loader: () => this.api.clients() });
}
