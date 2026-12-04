import { HttpClient, HttpErrorResponse, type HttpInterceptorFn } from '@angular/common/http';
import { Injectable, computed, inject, signal } from '@angular/core';
import { type CanActivateFn, Router } from '@angular/router';
import { catchError, firstValueFrom, throwError } from 'rxjs';

/** Header every request carries; the server refuses cookie requests that change something without it. */
export const CSRF_HEADER = 'x-agent-memory';

export type Role = 'admin' | 'member';

export interface Me {
  readonly client: string;
  readonly tenant: string;
  readonly role: Role;
}

/** Who is signed in: `undefined` until checked, `null` when nobody is. */
@Injectable({ providedIn: 'root' })
export class Auth {
  private readonly http = inject(HttpClient);
  readonly me = signal<Me | null | undefined>(undefined);
  readonly client = computed(() => {
    const me = this.me();
    return me === undefined ? undefined : (me?.client ?? null);
  });
  readonly tenant = computed(() => this.me()?.tenant ?? null);
  readonly isAdmin = computed(() => this.me()?.role === 'admin');

  async check(): Promise<Me | null> {
    try {
      this.me.set(await firstValueFrom(this.http.get<Me>('/auth/me')));
    } catch {
      this.me.set(null);
    }
    return this.me() ?? null;
  }

  async signIn(token: string): Promise<void> {
    this.me.set(await firstValueFrom(this.http.post<Me>('/auth/login', { token })));
  }

  async signOut(): Promise<void> {
    try {
      await firstValueFrom(this.http.post('/auth/logout', null));
    } finally {
      this.me.set(null);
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
        auth.me.set(null);
        void router.navigate(['/login'], { queryParams: { next: router.url } });
      }
      return throwError(() => error);
    }),
  );
};

export const signedIn: CanActivateFn = async (_route, state) => {
  const auth = inject(Auth);
  const router = inject(Router);
  const me = auth.me() === undefined ? await auth.check() : auth.me();
  return me ? true : router.createUrlTree(['/login'], { queryParams: { next: state.url } });
};

/** Lets only admins in; members land on the overview. The server refuses them as well. */
export const adminOnly: CanActivateFn = async (_route, state) => {
  const auth = inject(Auth);
  const router = inject(Router);
  const me = auth.me() === undefined ? await auth.check() : auth.me();
  if (!me) {
    return router.createUrlTree(['/login'], { queryParams: { next: state.url } });
  }
  return me.role === 'admin' ? true : router.createUrlTree(['/']);
};
