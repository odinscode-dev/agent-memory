import type { Routes } from '@angular/router';
import { adminOnly, signedIn } from './auth';
import { BriefingPage } from './briefing/briefing';
import { EntriesPage } from './entries/entries';
import { EntryPage } from './entries/entry';
import { HomePage } from './home/home';
import { ListPage } from './lists/list';
import { ListsPage } from './lists/lists';
import { NewListPage } from './lists/new-list';
import { LoginPage } from './login/login';
import { AdministrationPage } from './operations/administration';
import { ProbePage } from './operations/probe';
import { SessionsPage } from './operations/sessions';
import { ProjectPage } from './project/project';
import { SkillPage } from './skills/skill';
import { SkillsPage } from './skills/skills';

export const routes: Routes = [
  { path: 'login', component: LoginPage, title: 'Anmelden · agent-memory' },
  { path: '', component: HomePage, canActivate: [signedIn], title: 'Übersicht · agent-memory' },
  {
    path: 'projects/:project',
    component: ProjectPage,
    canActivate: [signedIn],
    title: 'Projekt · agent-memory',
  },
  {
    path: 'projects/:project/briefing',
    component: BriefingPage,
    canActivate: [signedIn],
    title: 'Briefing · agent-memory',
  },
  {
    path: 'projects/:project/entries',
    component: EntriesPage,
    canActivate: [signedIn],
    title: 'Einträge · agent-memory',
  },
  {
    path: 'projects/:project/entries/view',
    component: EntryPage,
    canActivate: [signedIn],
    title: 'Eintrag · agent-memory',
  },
  {
    path: 'projects/:project/skills',
    component: SkillsPage,
    canActivate: [signedIn],
    title: 'Skills · agent-memory',
  },
  {
    path: 'projects/:project/skills/view',
    component: SkillPage,
    canActivate: [signedIn],
    title: 'Skill · agent-memory',
  },
  {
    path: 'projects/:project/sessions',
    component: SessionsPage,
    canActivate: [signedIn],
    title: 'Sitzungen · agent-memory',
  },
  {
    path: 'projects/:project/code',
    loadComponent: () => import('./operations/code').then((m) => m.CodePage),
    canActivate: [signedIn],
    title: 'Code-Graph · agent-memory',
  },
  {
    path: 'projects/:project/search-probe',
    component: ProbePage,
    canActivate: [adminOnly],
    title: 'Suchprobe · agent-memory',
  },
  { path: 'search-probe', redirectTo: '' },
  {
    path: 'administration',
    component: AdministrationPage,
    canActivate: [adminOnly],
    title: 'Verwaltung · agent-memory',
  },
  { path: 'clients', redirectTo: 'administration' },
  {
    path: 'projects/:project/lists',
    component: ListsPage,
    canActivate: [signedIn],
    title: 'Aufgabenlisten · agent-memory',
  },
  {
    path: 'projects/:project/lists/new',
    component: NewListPage,
    canActivate: [signedIn],
    title: 'Neue Aufgabenliste · agent-memory',
  },
  {
    path: 'projects/:project/lists/:list',
    component: ListPage,
    canActivate: [signedIn],
    title: 'Aufgabenliste · agent-memory',
  },
  { path: '**', redirectTo: '' },
];
