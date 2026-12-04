import { HttpClient, HttpErrorResponse } from '@angular/common/http';
import { Injectable, inject } from '@angular/core';
import { firstValueFrom } from 'rxjs';
import type { Role } from './auth';

export interface ProjectSummary {
  readonly name: string;
  readonly entries: number;
  readonly open_task_lists: number;
  readonly last_activity: string | null;
}

export interface TaskCounts {
  readonly open: number;
  readonly in_progress: number;
  readonly done: number;
  readonly needs_input: number;
  readonly failed: number;
}

export interface TaskListSummary {
  readonly project: string;
  readonly name: string;
  readonly title: string;
  readonly status: 'open' | 'closed';
  readonly autopilot: boolean;
  readonly counts: TaskCounts;
  readonly created_by: string;
  readonly created_at: string;
  readonly closed_at: string | null;
}

export type EntryKind = 'decision' | 'fact' | 'rule' | 'note' | 'skill' | 'session' | 'state';
export type EntryFilter = 'current' | 'expired' | 'superseded' | 'all';
export type RelationKind = 'supersedes' | 'extends' | 'derived_from' | 'relates_to';

export interface EntryListing {
  readonly path: string;
  readonly kind: EntryKind;
  readonly summary: string;
  readonly tags: string[];
  readonly author: string;
  readonly version: number;
  readonly updated_at: string;
  readonly valid_until: string | null;
  readonly expired: boolean;
  readonly superseded_by: string[];
}

export interface Relation {
  readonly kind: RelationKind;
  readonly outgoing: boolean;
  readonly path: string;
  readonly summary: string;
}

export interface Entry {
  readonly id: string;
  readonly project: string;
  readonly path: string;
  readonly kind: EntryKind;
  readonly summary: string;
  readonly overview: string | null;
  readonly body: string;
  readonly tags: string[];
  readonly valid_until: string | null;
  readonly extra: unknown;
  readonly code_refs: string[];
  readonly author: string;
  readonly version: number;
  readonly created_at: string;
  readonly updated_at: string;
  readonly relations: Relation[];
}

export interface EntryVersion {
  readonly version: number;
  readonly kind: EntryKind;
  readonly summary: string;
  readonly overview: string | null;
  readonly body: string;
  readonly tags: string[];
  readonly valid_until: string | null;
  readonly author: string;
  readonly changed_at: string;
}

export interface SearchHit {
  readonly path: string;
  readonly kind: EntryKind;
  readonly summary: string;
  readonly updated_at: string;
  readonly score: number;
}

export interface RememberRequest {
  readonly path: string;
  readonly kind: EntryKind;
  readonly summary: string;
  readonly overview: string | null;
  readonly body: string;
  readonly tags: string[];
  readonly valid_until: string | null;
  readonly extra: unknown;
  readonly code_refs: string[];
}

export interface RelationChange {
  readonly from: string;
  readonly kind: RelationKind;
  readonly to: string;
}

export interface UpdateTaskList {
  readonly title?: string;
  readonly description?: string;
  readonly rules?: string;
}

export interface SkillFile {
  readonly path: string;
  readonly content: string;
  readonly base64?: boolean;
  readonly executable?: boolean;
}

export interface SkillSummary {
  readonly project: string | null;
  readonly name: string;
  readonly description: string;
  readonly version: number;
  readonly hash: string;
  readonly updated_at: string;
}

export interface Skill extends SkillSummary {
  readonly files: SkillFile[];
  readonly author: string;
}

export interface SkillVersion {
  readonly version: number;
  readonly description: string;
  readonly hash: string;
  readonly files: number;
  readonly author: string;
  readonly changed_at: string;
  readonly current: boolean;
}

export interface SessionInfo {
  readonly id: string;
  readonly agent: string;
  readonly started_at: string;
  readonly ended_at: string | null;
  readonly end_reason: string | null;
  readonly condensed_at: string | null;
  readonly condensed_bytes: number;
  readonly discarded_at: string | null;
  readonly needs_condensing: boolean;
}

export interface ClientInfo {
  readonly name: string;
  readonly tenant: string;
  readonly role: Role;
  readonly created_at: string;
  readonly last_used_at: string | null;
  readonly web_sessions: number;
}

export interface TenantInfo {
  readonly name: string;
  readonly created_at: string;
  readonly clients: number;
}

/** A new client with its token, which the server shows this once. */
export interface CreatedClient {
  readonly name: string;
  readonly tenant: string;
  readonly role: Role;
  readonly token: string;
}

export interface ProbeHit {
  readonly path: string;
  readonly kind: EntryKind;
  readonly summary: string;
  readonly distance: number;
  readonly words: boolean;
}

export interface SearchProbe {
  readonly max_distance: number;
  readonly hits: ProbeHit[];
}

export interface GraphStatus {
  readonly project: string;
  readonly commit: string;
  readonly node_count: number;
  readonly edge_count: number;
  readonly status: string;
  readonly error: string | null;
  readonly uploaded_by: string;
  readonly uploaded_at: string;
  readonly indexed_at: string | null;
  readonly pending: number;
}

export interface MapNode {
  readonly id: string;
  readonly label: string;
  readonly kind: string;
  readonly file: string | null;
  readonly degree: number;
}

export interface MapEdge {
  readonly source: string;
  readonly target: string;
  readonly relation: string;
}

export interface GraphMap {
  readonly project: string;
  readonly commit: string;
  readonly matching: number;
  readonly truncated: boolean;
  readonly nodes: MapNode[];
  readonly edges: MapEdge[];
}

export interface CodeHit {
  readonly node: CodeNode;
  readonly score: number;
}

export interface CodeNode {
  readonly id: string;
  readonly qualified: string;
  readonly kind: string;
  readonly source_file: string | null;
  readonly source_location: string | null;
}

export interface CodeNeighbors {
  readonly node: CodeNode;
  readonly neighbors: readonly { readonly relation: string; readonly outgoing: boolean; readonly node: CodeNode }[];
  readonly omitted: number;
}

export interface CodeImpact {
  readonly node: CodeNode;
  readonly depth: number;
  readonly dependents: readonly { readonly distance: number; readonly relation: string; readonly node: CodeNode }[];
  readonly omitted: number;
}

export interface CodeFile {
  readonly file: string;
  readonly nodes: readonly CodeNode[];
  readonly omitted: number;
  readonly used_by: readonly string[];
  readonly entries: readonly { readonly path: string; readonly kind: EntryKind; readonly summary: string }[];
}

export type TaskStatus = 'open' | 'in_progress' | 'done' | 'needs_input' | 'failed';

export interface Task {
  readonly position: number;
  readonly ref: string;
  readonly title: string;
  readonly body: string;
  readonly criteria: string[];
  readonly depends_on: string[];
  readonly status: TaskStatus;
  readonly note: string;
  readonly answer: string;
  readonly result: string;
  readonly evidence: string[];
  readonly claimed_by: string | null;
  readonly started_at: string | null;
  readonly finished_at: string | null;
  readonly worked_seconds: number;
}

export interface TaskLogEntry {
  readonly at: string;
  readonly ref: string | null;
  readonly kind: string;
  readonly text: string;
  readonly author: string;
}

export interface TaskListDetail {
  readonly summary: TaskListSummary;
  readonly description: string;
  readonly rules: string;
  readonly tasks: Task[];
  readonly log: TaskLogEntry[];
  readonly report: string | null;
}

export interface NewTask {
  readonly ref?: string;
  readonly title: string;
  readonly body?: string;
  readonly criteria?: string[];
  readonly depends_on?: string[];
}

export interface CreateTaskList {
  readonly project: string;
  readonly name: string;
  readonly title: string;
  readonly description: string;
  readonly rules: string;
  readonly autopilot: boolean;
  readonly tasks: NewTask[];
}

/** Worked minutes rounded to five, at least five, as booked for a ticket. */
export function bookedMinutes(workedSeconds: number): number {
  const minutes = Math.floor((workedSeconds + 30) / 60);
  return Math.max(5, Math.floor((minutes + 2) / 5) * 5);
}

export interface ProjectOverview extends ProjectSummary {
  readonly state: { readonly line: string; readonly updated_at: string; readonly author: string } | null;
  readonly task_lists: TaskListSummary[];
  readonly uncondensed_sessions: number;
}

export interface WaitingQuestion {
  readonly project: string;
  readonly list: string;
  readonly list_title: string;
  readonly ref: string;
  readonly title: string;
  readonly question: string;
  readonly since: string;
}

export interface ActiveTask {
  readonly project: string;
  readonly list: string;
  readonly list_title: string;
  readonly ref: string;
  readonly title: string;
  readonly client: string | null;
  readonly session: string | null;
  readonly started_at: string | null;
  readonly lease_until: string;
}

export interface EmbeddingBacklog {
  readonly project: string;
  readonly pending: number;
  readonly status: string;
  /** When background embedding starts each day, like `00:00`; null: at any time. */
  readonly window_start: string | null;
}

export interface Today {
  readonly tasks_done: number;
  readonly worked_seconds: number;
  readonly new_entries: number;
}

export interface EntryCounts {
  readonly total: number;
  readonly by_kind: Readonly<Record<string, number>>;
  readonly expiring: number;
}

export interface TaskTotals {
  readonly done: number;
  readonly total: number;
  readonly open_lists: number;
  readonly closed_lists: number;
}

export interface ListProgress extends TaskListSummary {
  readonly worked_seconds: number;
  readonly next: { readonly ref: string; readonly title: string } | null;
}

export interface SkillCounts {
  readonly project: number;
  readonly global: number;
  readonly latest: { readonly name: string; readonly version: number; readonly updated_at: string } | null;
}

export interface SessionCounts {
  readonly total: number;
  readonly running: number;
  readonly uncondensed: number;
}

export interface Cockpit {
  readonly project: string;
  readonly state: Entry | null;
  readonly waiting: readonly WaitingQuestion[];
  readonly failed: readonly WaitingQuestion[];
  readonly active: readonly ActiveTask[];
  readonly entries: EntryCounts;
  readonly tasks: TaskTotals;
  readonly task_lists: readonly ListProgress[];
  readonly skills: SkillCounts;
  readonly sessions: SessionCounts;
  readonly graph: GraphStatus | null;
  readonly recent: readonly EntryListing[];
  readonly condense: readonly CondenseRequest[];
}

export interface Overview {
  readonly projects: ProjectOverview[];
  readonly waiting: WaitingQuestion[];
  /** Failed tasks of open lists; `question` holds the reason. */
  readonly failed: WaitingQuestion[];
  readonly active: ActiveTask[];
  readonly embedding: EmbeddingBacklog[];
  readonly today: Today;
  readonly condense: CondenseRequest[];
}

export interface DeletedProject {
  readonly project: string;
  readonly entries: number;
  readonly task_lists: number;
  readonly sessions: number;
  readonly skills: number;
  readonly graph: boolean;
}

export type CondenseStatus = 'waiting' | 'running' | 'done' | 'failed' | 'expired';

/** Condensing asked for here and carried out by the CLI on the user's machine. */
export interface CondenseRequest {
  readonly id: string;
  /** Null: every project with sessions to condense. */
  readonly project: string | null;
  /** Null: every session of the project with new parts. */
  readonly session: string | null;
  readonly status: CondenseStatus;
  readonly requested_by: string;
  readonly requested_at: string;
  readonly started_at: string | null;
  readonly finished_at: string | null;
  readonly runner: string | null;
  readonly sessions: number;
  readonly entries: number;
  readonly error: string | null;
  /** Sessions a finished run skipped or could not condense, one per line. */
  readonly note: string | null;
}

export function total(counts: TaskCounts): number {
  return counts.open + counts.in_progress + counts.done + counts.needs_input + counts.failed;
}

/** The server's REST interface, as far as the pages use it. */
@Injectable({ providedIn: 'root' })
export class Api {
  private readonly http = inject(HttpClient);

  projects(): Promise<ProjectSummary[]> {
    return firstValueFrom(this.http.get<ProjectSummary[]>('/projects'));
  }

  overview(): Promise<Overview> {
    return firstValueFrom(this.http.get<Overview>('/overview'));
  }

  cockpit(project: string): Promise<Cockpit> {
    return firstValueFrom(this.http.get<Cockpit>(`/cockpit/${encodeURIComponent(project)}`));
  }

  requestCondense(project: string | null, session: string | null = null): Promise<CondenseRequest> {
    return firstValueFrom(this.http.post<CondenseRequest>('/condense/requests', { project, session }));
  }

  condenseRequest(id: string): Promise<CondenseRequest> {
    return firstValueFrom(this.http.get<CondenseRequest>(`/condense/requests/${encodeURIComponent(id)}`));
  }

  taskLists(project: string, closed: boolean): Promise<TaskListSummary[]> {
    return firstValueFrom(
      this.http.get<TaskListSummary[]>(`/task-lists/${encodeURIComponent(project)}`, {
        params: { closed },
      }),
    );
  }

  taskList(project: string, name: string): Promise<TaskListDetail> {
    return firstValueFrom(this.http.get<TaskListDetail>(listPath(project, name)));
  }

  createTaskList(request: CreateTaskList): Promise<TaskListDetail> {
    return firstValueFrom(
      this.http.post<TaskListDetail>(`/task-lists/${encodeURIComponent(request.project)}`, request),
    );
  }

  answerTask(project: string, name: string, ref: string, answer: string): Promise<Task> {
    return firstValueFrom(
      this.http.post<Task>(`${listPath(project, name)}/tasks/${encodeURIComponent(ref)}/answer`, { answer }),
    );
  }

  /** Removes a project with everything stored for it; `confirm` repeats its name. */
  deleteProject(project: string, confirm: string): Promise<DeletedProject> {
    return firstValueFrom(
      this.http.delete<DeletedProject>(`/project-data/${encodeURIComponent(project)}`, { params: { confirm } }),
    );
  }

  closeTaskList(project: string, name: string): Promise<{ report: string }> {
    return firstValueFrom(this.http.post<{ report: string }>(`${listPath(project, name)}/close`, null));
  }

  entries(project: string, kind: EntryKind | null, status: EntryFilter): Promise<EntryListing[]> {
    const params: Record<string, string> = { status };
    if (kind) {
      params['kind'] = kind;
    }
    return firstValueFrom(
      this.http.get<EntryListing[]>(`/catalog/${encodeURIComponent(project)}`, { params }),
    );
  }

  search(project: string, query: string, kind: EntryKind | null): Promise<SearchHit[]> {
    const params: Record<string, string> = { project, query, limit: '50' };
    if (kind) {
      params['kind'] = kind;
    }
    return firstValueFrom(this.http.get<SearchHit[]>('/search', { params }));
  }

  entry(path: string): Promise<Entry> {
    return firstValueFrom(this.http.get<Entry>(`/entries/${entryPath(path)}`));
  }

  versions(path: string): Promise<EntryVersion[]> {
    return firstValueFrom(this.http.get<EntryVersion[]>(`/versions/${entryPath(path)}`));
  }

  remember(request: RememberRequest): Promise<Entry> {
    return firstValueFrom(this.http.put<Entry>('/entries', request));
  }

  forget(path: string): Promise<Entry> {
    return firstValueFrom(this.http.delete<Entry>(`/entries/${entryPath(path)}`));
  }

  relate(change: RelationChange): Promise<void> {
    return firstValueFrom(this.http.post<void>('/relations', change));
  }

  unrelate(change: RelationChange): Promise<void> {
    return firstValueFrom(this.http.delete<void>('/relations', { body: change }));
  }

  updateTaskList(project: string, name: string, update: UpdateTaskList): Promise<TaskListDetail> {
    return firstValueFrom(this.http.patch<TaskListDetail>(listPath(project, name), update));
  }

  skills(project: string): Promise<SkillSummary[]> {
    return firstValueFrom(this.http.get<SkillSummary[]>('/skills', { params: { project } }));
  }

  skillVersions(project: string | null, name: string): Promise<SkillVersion[]> {
    return firstValueFrom(this.http.get<SkillVersion[]>(`${skillPath(project, name)}/versions`));
  }

  skillVersion(project: string | null, name: string, version: number): Promise<Skill> {
    return firstValueFrom(this.http.get<Skill>(`${skillPath(project, name)}/versions/${version}`));
  }

  restoreSkill(project: string | null, name: string, version: number): Promise<{ skill: Skill; changed: boolean }> {
    return firstValueFrom(
      this.http.post<{ skill: Skill; changed: boolean }>(`${skillPath(project, name)}/versions/${version}/restore`, null),
    );
  }

  discardSession(id: string): Promise<void> {
    return firstValueFrom(this.http.post<void>(`/sessions/${encodeURIComponent(id)}/discard`, null));
  }

  restoreSession(id: string): Promise<void> {
    return firstValueFrom(this.http.post<void>(`/sessions/${encodeURIComponent(id)}/restore`, null));
  }

  sessions(project: string): Promise<SessionInfo[]> {
    return firstValueFrom(this.http.get<SessionInfo[]>(`/session-history/${encodeURIComponent(project)}`));
  }

  clients(): Promise<ClientInfo[]> {
    return firstValueFrom(this.http.get<ClientInfo[]>('/admin/clients'));
  }

  addClient(name: string, tenant: string, role: Role): Promise<CreatedClient> {
    return firstValueFrom(this.http.post<CreatedClient>('/admin/clients', { name, tenant, role }));
  }

  removeClient(name: string): Promise<void> {
    return firstValueFrom(this.http.delete<void>(`/admin/clients/${encodeURIComponent(name)}`));
  }

  tenants(): Promise<TenantInfo[]> {
    return firstValueFrom(this.http.get<TenantInfo[]>('/admin/tenants'));
  }

  addTenant(name: string): Promise<void> {
    return firstValueFrom(this.http.post<void>('/admin/tenants', { name }));
  }

  removeTenant(name: string): Promise<void> {
    return firstValueFrom(this.http.delete<void>(`/admin/tenants/${encodeURIComponent(name)}`));
  }

  probe(project: string, query: string): Promise<SearchProbe> {
    return firstValueFrom(this.http.get<SearchProbe>('/admin/probe', { params: { project, query } }));
  }

  /** The code graph of a project, or null when there is none. */
  async graph(project: string): Promise<GraphStatus | null> {
    try {
      return await firstValueFrom(this.http.get<GraphStatus>(`/graphs/${encodeURIComponent(project)}`));
    } catch (error) {
      if (error instanceof HttpErrorResponse && error.status === 404) {
        return null;
      }
      throw error;
    }
  }

  /** Nodes and edges of the code graph for drawing; the best connected nodes when cut. */
  graphMap(
    project: string,
    filter: { kinds?: readonly string[]; prefix?: string; limit?: number } = {},
  ): Promise<GraphMap> {
    const params: Record<string, string> = {};
    if (filter.kinds?.length) params['kind'] = filter.kinds.join(',');
    if (filter.prefix) params['prefix'] = filter.prefix;
    if (filter.limit !== undefined) params['limit'] = String(filter.limit);
    return firstValueFrom(
      this.http.get<GraphMap>(`/graphs/${encodeURIComponent(project)}/map`, { params }),
    );
  }

  codeSearch(project: string, query: string): Promise<CodeHit[]> {
    return firstValueFrom(
      this.http.get<CodeHit[]>(`/graphs/${encodeURIComponent(project)}/search`, { params: { query, limit: '20' } }),
    );
  }

  codeNeighbors(project: string, node: string): Promise<CodeNeighbors> {
    return firstValueFrom(
      this.http.get<CodeNeighbors>(`/graphs/${encodeURIComponent(project)}/neighbors`, { params: { node } }),
    );
  }

  codeImpact(project: string, node: string, depth = 3): Promise<CodeImpact> {
    return firstValueFrom(
      this.http.get<CodeImpact>(`/graphs/${encodeURIComponent(project)}/impact`, {
        params: { node, depth: String(depth) },
      }),
    );
  }

  codeFile(project: string, path: string): Promise<CodeFile> {
    return firstValueFrom(
      this.http.get<CodeFile>(`/graphs/${encodeURIComponent(project)}/file`, { params: { path } }),
    );
  }

  briefing(project: string): Promise<string> {
    return firstValueFrom(
      this.http.get(`/context/${encodeURIComponent(project)}`, { responseType: 'text' }),
    );
  }
}

function listPath(project: string, name: string): string {
  return `/task-lists/${encodeURIComponent(project)}/${encodeURIComponent(name)}`;
}

function entryPath(path: string): string {
  return path.split('/').map(encodeURIComponent).join('/');
}

function skillPath(project: string | null, name: string): string {
  return project === null
    ? `/skills/global/${encodeURIComponent(name)}`
    : `/skills/project/${encodeURIComponent(project)}/${encodeURIComponent(name)}`;
}
