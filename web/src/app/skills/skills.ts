import { DatePipe } from '@angular/common';
import { ChangeDetectionStrategy, Component, inject, input, resource } from '@angular/core';
import { RouterLink } from '@angular/router';
import { Alert, Empty, Link, NumericCell, Spinner, Table } from '@odinscode/carbide-ng-core';
import { Api } from '../api';

@Component({
  selector: 'am-skills',
  imports: [Empty, DatePipe, RouterLink, Alert, Link, NumericCell, Spinner, Table],
  templateUrl: './skills.html',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class SkillsPage {
  private readonly api = inject(Api);
  readonly project = input.required<string>();

  protected readonly skills = resource({
    params: () => ({ project: this.project() }),
    loader: ({ params }) => this.api.skills(params.project),
  });
}
