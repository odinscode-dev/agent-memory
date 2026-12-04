import { ChangeDetectionStrategy, Component, computed, effect, inject, signal } from '@angular/core';
import { NavigationEnd, Router, RouterLink, RouterOutlet } from '@angular/router';
import { Menu, MenuItem, Select } from '@odinscode/carbide-ng-core';
import {
  iconChartNetwork,
  iconDashboard,
  iconDocument,
  iconFolder,
  iconHistory,
  iconHome,
  iconListChecked,
  iconNotebook,
  iconSearchLocate,
  iconSkillLevel,
  iconUserMultiple,
} from '@odinscode/carbide-ng-icons';
import {
  DEFAULT_SHELL_PREFERENCES,
  Shell,
  ShellHeader,
  type AlertLabels,
  ShellAlerts,
  ShellNav,
  type ShellNavGroup,
  type ShellPreferences,
  ShellUser,
} from '@odinscode/carbide-ng-shell';
import { filter } from 'rxjs';
import { Auth } from './auth';
import { Projects } from './projects';
import { Waiting } from './waiting';

const PREFERENCES_KEY = 'agent-memory.shell';

function loadPreferences(): ShellPreferences {
  try {
    const stored = localStorage.getItem(PREFERENCES_KEY);
    return stored ? { ...DEFAULT_SHELL_PREFERENCES, ...JSON.parse(stored) } : DEFAULT_SHELL_PREFERENCES;
  } catch {
    return DEFAULT_SHELL_PREFERENCES;
  }
}

@Component({
  selector: 'am-root',
  imports: [RouterLink, RouterOutlet, Shell, ShellAlerts, ShellHeader, ShellNav, ShellUser, Menu, MenuItem, Select],
  templateUrl: './app.html',
  styleUrl: './app.css',
  changeDetection: ChangeDetectionStrategy.OnPush,
})
export class App {
  protected readonly auth = inject(Auth);
  protected readonly projects = inject(Projects);
  protected readonly waiting = inject(Waiting);

  protected readonly alertLabels: Partial<AlertLabels> = {
    severity: {
      alarm: { one: 'gescheitert', many: 'gescheitert' },
      warning: { one: 'Rückfrage', many: 'Rückfragen' },
      notice: { one: 'Projekt zu verdichten', many: 'Projekte zu verdichten' },
    },
    region: 'Wartet auf dich',
    quiet: 'Nichts wartet auf dich',
    unknown: 'Stand unbekannt',
    checkedAt: 'geprüft {time}',
    drawerTitle: 'Wartet auf dich',
    all: 'Alle',
    close: 'Schließen',
    openLink: 'Öffnen',
    footer: 'Rückfragen beantwortest du in ihrer Aufgabenliste oder auf der Übersicht.',
    emptyFilter: 'Nichts offen.',
    newAlarm: 'Neu: {count} offen',
  };
  private readonly router = inject(Router);

  protected readonly preferences = signal<ShellPreferences>(loadPreferences());
  protected readonly onLoginPage = signal(false);

  protected readonly menuLabels = {
    open: 'Menü öffnen',
    close: 'Menü schließen',
    collapse: 'Menü einklappen',
    expand: 'Menü ausklappen',
  };

  protected readonly groups = computed<ShellNavGroup[]>(() => {
    const overview: ShellNavGroup = {
      id: 'overview',
      items: [{ id: 'home', label: 'Übersicht', icon: iconHome, route: '/', count: this.waiting.count() || undefined }],
    };
    const project = this.projects.current();
    if (!project) {
      return [overview];
    }
    const base = ['/projects', project];
    return [
      overview,
      {
        id: 'project',
        label: project,
        short: project.slice(0, 2).toUpperCase(),
        icon: iconFolder,
        items: [
          { id: 'project-home', label: 'Cockpit', icon: iconDashboard, route: base },
          {
            id: 'tasks',
            label: 'Aufgabenlisten',
            icon: iconListChecked,
            route: [...base, 'lists'],
            count: this.waiting.countFor(project) || undefined,
          },
          { id: 'briefing', label: 'Briefing', icon: iconNotebook, route: [...base, 'briefing'] },
          { id: 'entries', label: 'Einträge', icon: iconDocument, route: [...base, 'entries'] },
          { id: 'skills', label: 'Skills', icon: iconSkillLevel, route: [...base, 'skills'] },
          { id: 'sessions', label: 'Sitzungen', icon: iconHistory, route: [...base, 'sessions'] },
          { id: 'code', label: 'Code-Graph', icon: iconChartNetwork, route: [...base, 'code'] },
          ...(this.auth.isAdmin()
            ? [{ id: 'search-probe', label: 'Suchprobe', icon: iconSearchLocate, route: [...base, 'search-probe'] }]
            : []),
        ],
      },
    ];
  });

  protected readonly footerGroups = computed<ShellNavGroup[]>(() =>
    this.auth.isAdmin()
      ? [
          {
            id: 'admin',
            items: [{ id: 'administration', label: 'Verwaltung', icon: iconUserMultiple, route: '/administration' }],
          },
        ]
      : [],
  );

  constructor() {
    this.router.events.pipe(filter((event) => event instanceof NavigationEnd)).subscribe(() => {
      this.onLoginPage.set(this.router.url.startsWith('/login'));
      const match = /^\/projects\/([^/?#]+)/.exec(this.router.url);
      if (match) {
        this.projects.current.set(decodeURIComponent(match[1]));
      }
    });
    effect(() => {
      try {
        localStorage.setItem(PREFERENCES_KEY, JSON.stringify(this.preferences()));
      } catch {
        // Storage may be unavailable; the preferences then last for this page only.
      }
    });
  }

  protected selectProject(name: string): void {
    void this.router.navigate(name ? ['/projects', name] : ['/']);
  }

  protected async signOut(): Promise<void> {
    await this.auth.signOut();
    await this.router.navigate(['/login']);
  }
}
