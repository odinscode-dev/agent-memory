import {
  ChangeDetectionStrategy,
  Component,
  computed,
  inject,
  input,
  resource,
  signal,
  ViewEncapsulation,
} from '@angular/core';
import { Alert, Button, Spinner, Tab, Tabs } from '@odinscode/carbide-ng-core';
import { marked } from 'marked';
import { Api } from '../api';

@Component({
  selector: 'am-briefing',
  imports: [Alert, Button, Spinner, Tab, Tabs],
  templateUrl: './briefing.html',
  styleUrl: './briefing.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
  // The rendered Markdown is inserted as HTML and carries no encapsulation attributes.
  encapsulation: ViewEncapsulation.None,
})
export class BriefingPage {
  private readonly api = inject(Api);
  readonly project = input.required<string>();
  protected readonly view = signal<string | undefined>('rendered');
  protected readonly copied = signal(false);

  protected readonly briefing = resource({
    params: () => ({ project: this.project() }),
    loader: ({ params }) => this.api.briefing(params.project),
  });

  /** The briefing as HTML; Angular sanitises it when it is bound to innerHTML. */
  protected readonly html = computed(() => {
    const text = this.briefing.value();
    return text === undefined ? '' : (marked.parse(text, { async: false, gfm: true }) as string);
  });

  protected readonly characters = computed(() => this.briefing.value()?.length ?? 0);

  protected async copy(): Promise<void> {
    const text = this.briefing.value();
    if (text === undefined) {
      return;
    }
    try {
      await navigator.clipboard.writeText(text);
      this.copied.set(true);
      setTimeout(() => this.copied.set(false), 2000);
    } catch {
      this.copied.set(false);
    }
  }
}
