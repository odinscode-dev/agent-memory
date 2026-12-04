import { DatePipe } from '@angular/common';
import { HttpErrorResponse } from '@angular/common/http';
import { ChangeDetectionStrategy, Component, inject, resource, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { Alert, Badge, Button, FormField, Input, NumericCell, Select, Spinner, Table } from '@odinscode/carbide-ng-core';
import { Api, type CreatedClient } from '../api';
import { Auth, type Role } from '../auth';

function serverMessage(error: unknown, fallback: string): string {
  return error instanceof HttpErrorResponse && typeof error.error?.error === 'string' ? error.error.error : fallback;
}

@Component({
  selector: 'am-administration',
  imports: [DatePipe, FormsModule, Alert, Badge, Button, FormField, Input, NumericCell, Select, Spinner, Table],
  templateUrl: './administration.html',
  styleUrl: './operations.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class AdministrationPage {
  private readonly api = inject(Api);
  protected readonly auth = inject(Auth);

  protected readonly tenants = resource({ loader: () => this.api.tenants() });
  protected readonly clients = resource({ loader: () => this.api.clients() });

  protected readonly tenantName = signal('');
  protected readonly clientName = signal('');
  protected readonly clientTenant = signal('');
  protected readonly clientRole = signal<Role>('member');
  protected readonly created = signal<CreatedClient | null>(null);
  protected readonly confirmRemove = signal<string | null>(null);
  protected readonly busy = signal(false);
  protected readonly error = signal<string | null>(null);

  protected async addTenant(): Promise<void> {
    const name = this.tenantName().trim();
    await this.run('Der Mandant ließ sich nicht anlegen.', async () => {
      await this.api.addTenant(name);
      this.tenantName.set('');
      this.clientTenant.set(name);
    });
  }

  protected async removeTenant(name: string): Promise<void> {
    await this.run('Der Mandant ließ sich nicht entfernen.', () => this.api.removeTenant(name));
  }

  protected async addClient(): Promise<void> {
    await this.run('Der Zugang ließ sich nicht anlegen.', async () => {
      this.created.set(await this.api.addClient(this.clientName().trim(), this.clientTenant(), this.clientRole()));
      this.clientName.set('');
    });
  }

  protected async removeClient(name: string): Promise<void> {
    await this.run('Der Zugang ließ sich nicht entfernen.', () => this.api.removeClient(name));
  }

  protected async copy(token: string): Promise<void> {
    try {
      await navigator.clipboard.writeText(token);
    } catch {
      // Without clipboard access the token stays visible for copying by hand.
    }
  }

  private async run(fallback: string, action: () => Promise<void>): Promise<void> {
    this.busy.set(true);
    this.error.set(null);
    this.confirmRemove.set(null);
    try {
      await action();
    } catch (error) {
      this.error.set(serverMessage(error, fallback));
    } finally {
      this.busy.set(false);
      this.tenants.reload();
      this.clients.reload();
    }
  }
}
