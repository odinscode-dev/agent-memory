import { HttpErrorResponse } from '@angular/common/http';
import { ChangeDetectionStrategy, Component, inject, input, signal } from '@angular/core';
import { FormsModule } from '@angular/forms';
import { Router } from '@angular/router';
import { Alert, Button, FormField, Input } from '@odinscode/carbide-ng-core';
import { Auth } from '../auth';

@Component({
  selector: 'am-login',
  imports: [FormsModule, Alert, Button, FormField, Input],
  templateUrl: './login.html',
  styleUrl: './login.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class LoginPage {
  private readonly auth = inject(Auth);
  private readonly router = inject(Router);

  /** Where to go after signing in, from the query string. */
  readonly next = input<string>();

  protected readonly token = signal('');
  protected readonly busy = signal(false);
  protected readonly error = signal<string | null>(null);

  protected async submit(): Promise<void> {
    const token = this.token().trim();
    if (!token) {
      this.error.set('Bitte das Token eingeben.');
      return;
    }
    this.busy.set(true);
    this.error.set(null);
    try {
      await this.auth.signIn(token);
      const next = this.next();
      await this.router.navigateByUrl(next?.startsWith('/') && !next.startsWith('//') ? next : '/');
    } catch (error) {
      this.error.set(
        error instanceof HttpErrorResponse && error.status === 401
          ? 'Das Token ist unbekannt.'
          : 'Die Anmeldung ist fehlgeschlagen. Ist der Server erreichbar?',
      );
    } finally {
      this.busy.set(false);
    }
  }
}
