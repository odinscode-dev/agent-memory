import { HttpClient, HttpErrorResponse, type HttpInterceptorFn } from '@angular/common/http';
import { Injectable, inject, signal } from '@angular/core';
import { type CanActivateFn, Router } from '@angular/router';
import { catchError, firstValueFrom, throwError } from 'rxjs';

/** Header every request carries; the server refuses cookie requests that change something without it. */
export const CSRF_HEADER = 'x-agent-memory';

interface Me {
  readonly client: string;
}

/** Who is signed in: `undefined` until checked, `null` when nobody is. */
@Injectable({ providedIn: 'root' })
export class Auth {
  private readonly http = inject(HttpClient);
  readonly client = signal<string | null | undefined>(undefined);

  async check(): Promise<string | null> {
    try {
      const me = await firstValueFrom(this.http.get<Me>('/auth/me'));
      this.client.set(me.client);
    } catch {
      this.client.set(null);
    }
    return this.client() ?? null;
  }

  async signIn(token: string): Promise<void> {
    const me = await firstValueFrom(this.http.post<Me>('/auth/login', { token }));
    this.client.set(me.client);
  }

  async signOut(): Promise<void> {
    try {
      await firstValueFrom(this.http.post('/auth/logout', null));
    } finally {
      this.client.set(null);
    }
  }
}

export const csrfInterceptor: HttpInterceptorFn = (request, next) =>
  next(request.clone({ setHeaders: { [CSRF_HEADER]: '1' } }));

/** Sends the browser to the sign-in page when the session has ended. */
export const sessionInterceptor: HttpInterceptorFn = (request, next) => {
  const auth = inject(Auth);
  const router = inject(Router);
  return next(request).pipe(
    catchError((error: unknown) => {
      if (error instanceof HttpErrorResponse && error.status === 401 && !request.url.startsWith('/auth/')) {
        auth.client.set(null);
        void router.navigate(['/login'], { queryParams: { next: router.url } });
      }
      return throwError(() => error);
    }),
  );
};

export const signedIn: CanActivateFn = async (_route, state) => {
  const auth = inject(Auth);
  const router = inject(Router);
  const client = auth.client() === undefined ? await auth.check() : auth.client();
  return client ? true : router.createUrlTree(['/login'], { queryParams: { next: state.url } });
};
