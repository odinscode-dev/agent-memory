import { Injectable, computed, inject, resource, signal } from '@angular/core';
import { Api } from './api';
import { Auth } from './auth';

/** The projects for the selection and the one being looked at. */
import { reloadEvery } from './waiting';
@Injectable({ providedIn: 'root' })
export class Projects {
  private readonly api = inject(Api);
  private readonly auth = inject(Auth);

  readonly current = signal<string | null>(null);

  readonly list = resource({
    params: () => this.auth.client() ?? undefined,
    loader: () => this.api.projects(),
  });
  private readonly reloadsList = reloadEvery(this.list);

  /** Names for the selection, with the current project even if nothing is stored for it yet. */
  readonly names = computed(() => {
    const names = (this.list.value() ?? []).map((project) => project.name);
    const current = this.current();
    return current && !names.includes(current) ? [current, ...names] : names;
  });
}
