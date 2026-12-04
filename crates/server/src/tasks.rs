//! Task lists: storage, handing out tasks, finishing them and the check that keeps an agent
//! working while its list has tasks left.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use agent_memory_core::tasks::{
    BlockedTask, CreateTaskList, FinishTask, NewTask, NextTask, StopCheck, Task, TaskCounts,
    TaskListDetail, TaskListSummary, TaskLogEntry, TaskStatus, UpdateTaskList,
};
use agent_memory_core::validate_segment;
use chrono::{DateTime, Utc};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use crate::store::{Store, StoreError};

/// SQL assembled from the constants of this module only, never from input.
macro_rules! sql {
    ($($arg:tt)*) => {
        sqlx::AssertSqlSafe(format!($($arg)*))
    };
}

/// How long a taken task stays reserved without any sign of life from its agent.
const LEASE: &str = "2 hours";
/// Adds the time since the holder was last active, if that gap is short enough to count as
/// work, and marks the holder active now. Longer gaps are pauses and add nothing.
const ACCRUE: &str = "worked_seconds = t.worked_seconds + coalesce(
         case when now() - t.active_at <= interval '15 minutes'
              then extract(epoch from now() - t.active_at)::bigint end, 0),
     active_at = now()";
const MAX_TASKS: usize = 500;
const MAX_REF_CHARS: usize = 100;
const LOG_IN_DETAIL: i64 = 100;
const REPORT_RESULT_CHARS: usize = 600;

/// The condition under which a task can be taken: open or abandoned, and every task it
/// depends on done.
const TAKEABLE: &str = "(t.status = 'open' or (t.status = 'in_progress' and t.lease_until < now()))
     and not exists (
         select 1 from unnest(t.depends_on) dep
         where not exists (select 1 from tasks d where d.id = dep and d.status = 'done'))";

const TASK_COLUMNS: &str = "t.id, t.position, t.ref, t.title, t.body, t.criteria,
     array(select d.ref from tasks d where d.id = any(t.depends_on) order by d.position)
         as depends_refs,
     t.status, t.note, t.answer, t.result, t.evidence, t.claimed_by, t.lease_until, t.started_at,
     t.finished_at, t.worked_seconds";

#[derive(sqlx::FromRow)]
struct ListRow {
    id: Uuid,
    project: String,
    name: String,
    title: String,
    description: String,
    rules: String,
    autopilot: bool,
    status: String,
    description_version: i32,
    report: Option<String>,
    created_by: String,
    created_at: DateTime<Utc>,
    closed_at: Option<DateTime<Utc>>,
}

const LIST_COLUMNS: &str = "id, project, name, title, description, rules, autopilot, status,
     description_version, report, created_by, created_at, closed_at";

#[derive(sqlx::FromRow)]
struct TaskRow {
    id: Uuid,
    position: i32,
    #[sqlx(rename = "ref")]
    reference: String,
    title: String,
    body: String,
    criteria: Vec<String>,
    depends_refs: Vec<String>,
    status: String,
    note: String,
    answer: String,
    result: String,
    evidence: Vec<String>,
    claimed_by: Option<String>,
    lease_until: Option<DateTime<Utc>>,
    started_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    worked_seconds: i64,
}

impl TaskRow {
    fn into_task(self) -> Result<Task, StoreError> {
        Ok(Task {
            status: self
                .status
                .parse()
                .map_err(|e| StoreError::Invalid(format!("stored task {}: {e}", self.reference)))?,
            position: self.position,
            reference: self.reference,
            title: self.title,
            body: self.body,
            criteria: self.criteria,
            depends_on: self.depends_refs,
            note: self.note,
            answer: self.answer,
            result: self.result,
            evidence: self.evidence,
            claimed_by: self.claimed_by,
            started_at: self.started_at,
            finished_at: self.finished_at,
            worked_seconds: self.worked_seconds,
        })
    }
}

fn tasks_from(rows: Vec<TaskRow>) -> Result<Vec<Task>, StoreError> {
    rows.into_iter().map(TaskRow::into_task).collect()
}

/// A task prepared for insertion.
struct PreparedTask {
    id: Uuid,
    reference: String,
    title: String,
    body: String,
    criteria: Vec<String>,
    depends_on: Vec<String>,
}

fn clean_lines(lines: Vec<String>) -> Vec<String> {
    lines
        .into_iter()
        .map(|line| line.trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect()
}

/// Checks new tasks against each other and the tasks already in the list (`existing` maps refs
/// to ids and to the refs they depend on). Missing refs are numbered after their position.
fn prepare_tasks(
    tasks: Vec<NewTask>,
    first_position: i32,
    existing: &HashMap<String, (Uuid, Vec<String>)>,
) -> Result<Vec<PreparedTask>, StoreError> {
    if tasks.is_empty() {
        return Err(StoreError::Invalid(
            "a task list needs at least one task".into(),
        ));
    }
    if existing.len() + tasks.len() > MAX_TASKS {
        return Err(StoreError::Invalid(format!(
            "a task list holds at most {MAX_TASKS} tasks"
        )));
    }
    let mut prepared = Vec::with_capacity(tasks.len());
    let mut refs: HashSet<String> = existing.keys().cloned().collect();
    // Refs given by the caller are reserved first, so that generated ones step around them.
    let given: HashSet<String> = tasks
        .iter()
        .filter_map(|t| t.reference.as_deref().map(str::trim))
        .filter(|r| !r.is_empty())
        .map(str::to_owned)
        .collect();
    let mut next_number = first_position;
    for (offset, task) in tasks.into_iter().enumerate() {
        let position = first_position + i32::try_from(offset).unwrap_or(i32::MAX);
        next_number = next_number.max(position);
        let reference = match task
            .reference
            .map(|r| r.trim().to_owned())
            .filter(|r| !r.is_empty())
        {
            Some(reference) => reference,
            None => loop {
                let candidate = format!("T{next_number}");
                next_number += 1;
                if !refs.contains(&candidate) && !given.contains(&candidate) {
                    break candidate;
                }
            },
        };
        if reference.chars().count() > MAX_REF_CHARS
            || reference.contains(|c: char| c.is_whitespace() || c == '/')
        {
            return Err(StoreError::Invalid(format!(
                "task ref `{reference}` must be at most {MAX_REF_CHARS} characters without \
                 spaces or `/`"
            )));
        }
        if !refs.insert(reference.clone()) {
            return Err(StoreError::Invalid(format!(
                "task ref `{reference}` is used twice"
            )));
        }
        let title = task.title.trim().to_owned();
        if title.is_empty() {
            return Err(StoreError::Invalid(format!(
                "task `{reference}` needs a title"
            )));
        }
        prepared.push(PreparedTask {
            id: Uuid::now_v7(),
            reference,
            title,
            body: task.body.trim().to_owned(),
            criteria: clean_lines(task.criteria),
            depends_on: clean_lines(task.depends_on),
        });
    }

    let mut graph: HashMap<&str, Vec<&str>> = existing
        .iter()
        .map(|(r, (_, deps))| (r.as_str(), deps.iter().map(String::as_str).collect()))
        .collect();
    for task in &prepared {
        for dependency in &task.depends_on {
            if !refs.contains(dependency) {
                return Err(StoreError::Invalid(format!(
                    "task `{}` depends on `{dependency}`, which is not in the list",
                    task.reference
                )));
            }
        }
        graph.insert(
            task.reference.as_str(),
            task.depends_on.iter().map(String::as_str).collect(),
        );
    }
    if let Some(reference) = find_cycle(&graph) {
        return Err(StoreError::Invalid(format!(
            "the dependencies of `{reference}` form a cycle"
        )));
    }
    Ok(prepared)
}

/// Returns a node on a dependency cycle, if there is one.
fn find_cycle<'a>(graph: &HashMap<&'a str, Vec<&'a str>>) -> Option<&'a str> {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Visiting,
        Done,
    }
    fn visit<'a>(
        node: &'a str,
        graph: &HashMap<&'a str, Vec<&'a str>>,
        marks: &mut HashMap<&'a str, Mark>,
    ) -> Option<&'a str> {
        match marks.get(node) {
            Some(Mark::Done) => return None,
            Some(Mark::Visiting) => return Some(node),
            None => {}
        }
        marks.insert(node, Mark::Visiting);
        for &next in graph.get(node).into_iter().flatten() {
            if let Some(found) = visit(next, graph, marks) {
                return Some(found);
            }
        }
        marks.insert(node, Mark::Done);
        None
    }
    let mut marks = HashMap::new();
    let mut nodes: Vec<&str> = graph.keys().copied().collect();
    nodes.sort_unstable();
    nodes
        .into_iter()
        .find_map(|node| visit(node, graph, &mut marks))
}

fn first_line(text: &str, max: usize) -> String {
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    if line.chars().count() <= max {
        line.to_owned()
    } else {
        format!("{}…", line.chars().take(max).collect::<String>())
    }
}

async fn log(
    tx: &mut Transaction<'_, Postgres>,
    list_id: Uuid,
    task_id: Option<Uuid>,
    kind: &str,
    text: &str,
    author: &str,
) -> Result<(), StoreError> {
    log_for(tx, list_id, task_id, kind, text, author, None).await
}

/// A log line written by an agent session.
async fn log_for(
    tx: &mut Transaction<'_, Postgres>,
    list_id: Uuid,
    task_id: Option<Uuid>,
    kind: &str,
    text: &str,
    author: &str,
    session: Option<&str>,
) -> Result<(), StoreError> {
    sqlx::query(
        "insert into task_log (list_id, task_id, kind, text, author, session)
         values ($1, $2, $3, $4, $5, $6)",
    )
    .bind(list_id)
    .bind(task_id)
    .bind(kind)
    .bind(text)
    .bind(author)
    .bind(session)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

impl Store {
    /// Creates a task list with its tasks, in the given order.
    pub async fn create_task_list(
        &self,
        author: &str,
        request: CreateTaskList,
    ) -> Result<TaskListDetail, StoreError> {
        validate_segment(&request.project)?;
        validate_segment(&request.name)?;
        let title = request.title.trim();
        if title.is_empty() {
            return Err(StoreError::Invalid("the list needs a title".into()));
        }
        let tasks = prepare_tasks(request.tasks, 1, &HashMap::new())?;

        let mut tx = self.pool.begin().await?;
        let list_id = Uuid::now_v7();
        let inserted = sqlx::query(
            "insert into task_lists
                 (id, project, name, title, description, rules, autopilot, created_by, tenant_id)
             values ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             on conflict (tenant_id, project, name) do nothing",
        )
        .bind(list_id)
        .bind(&request.project)
        .bind(&request.name)
        .bind(title)
        .bind(request.description.trim())
        .bind(request.rules.trim())
        .bind(request.autopilot.unwrap_or(true))
        .bind(author)
        .bind(self.tenant()?)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if inserted == 0 {
            let closed: bool = sqlx::query_scalar(
                "select status = 'closed' from task_lists
                 where tenant_id = $3 and project = $1 and name = $2",
            )
            .bind(&request.project)
            .bind(&request.name)
            .bind(self.tenant()?)
            .fetch_one(&mut *tx)
            .await?;
            return Err(StoreError::Invalid(if closed {
                format!(
                    "a closed task list `{}` exists in {}; pick another name",
                    request.name, request.project
                )
            } else {
                format!(
                    "a task list `{}` already exists in {}; add tasks to it with `add_tasks` or \
                     pick another name",
                    request.name, request.project
                )
            }));
        }
        insert_tasks(&mut tx, list_id, 1, &tasks, &HashMap::new()).await?;
        log(
            &mut tx,
            list_id,
            None,
            "created",
            &format!("Created with {} tasks.", tasks.len()),
            author,
        )
        .await?;
        tx.commit().await?;
        self.task_list(&request.project, &request.name).await
    }

    /// Appends tasks to an open list.
    pub async fn add_tasks(
        &self,
        author: &str,
        project: &str,
        name: &str,
        tasks: Vec<NewTask>,
    ) -> Result<TaskListDetail, StoreError> {
        let mut tx = self.pool.begin().await?;
        let list = open_list_for_update(&mut tx, self.tenant()?, project, name).await?;
        let existing: Vec<(String, Uuid, Vec<String>)> = sqlx::query_as(
            "select t.ref, t.id,
                    array(select d.ref from tasks d where d.id = any(t.depends_on))
             from tasks t where t.list_id = $1",
        )
        .bind(list.id)
        .fetch_all(&mut *tx)
        .await?;
        let existing: HashMap<String, (Uuid, Vec<String>)> = existing
            .into_iter()
            .map(|(reference, id, deps)| (reference, (id, deps)))
            .collect();
        let next_position: i32 = sqlx::query_scalar(
            "select coalesce(max(position), 0) + 1 from tasks where list_id = $1",
        )
        .bind(list.id)
        .fetch_one(&mut *tx)
        .await?;
        let prepared = prepare_tasks(tasks, next_position, &existing)?;
        insert_tasks(&mut tx, list.id, next_position, &prepared, &existing).await?;
        let refs: Vec<&str> = prepared.iter().map(|t| t.reference.as_str()).collect();
        log(
            &mut tx,
            list.id,
            None,
            "added",
            &format!("Added {}.", refs.join(", ")),
            author,
        )
        .await?;
        tx.commit().await?;
        self.task_list(project, name).await
    }

    /// The lists of a project, open ones first.
    pub async fn task_lists(
        &self,
        project: &str,
        with_closed: bool,
    ) -> Result<Vec<TaskListSummary>, StoreError> {
        validate_segment(project)?;
        let rows: Vec<ListRow> = sqlx::query_as(sql!(
            "select {LIST_COLUMNS} from task_lists
             where tenant_id = $3 and project = $1 and ($2 or status = 'open')
             order by status = 'closed', created_at desc"
        ))
        .bind(project)
        .bind(with_closed)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        let mut lists = Vec::with_capacity(rows.len());
        for row in rows {
            let counts = self.task_counts(row.id).await?;
            lists.push(summary(&row, counts));
        }
        Ok(lists)
    }

    /// A list with all tasks and its latest log.
    pub async fn task_list(&self, project: &str, name: &str) -> Result<TaskListDetail, StoreError> {
        let row = self.list_row(project, name).await?;
        let tasks: Vec<TaskRow> = sqlx::query_as(sql!(
            "select {TASK_COLUMNS} from tasks t where t.list_id = $1 order by t.position"
        ))
        .bind(row.id)
        .fetch_all(&self.pool)
        .await?;
        let tasks = tasks_from(tasks)?;
        let mut log: Vec<TaskLogEntry> =
            sqlx::query_as::<_, (DateTime<Utc>, Option<String>, String, String, String)>(
                "select l.at, t.ref, l.kind, l.text, l.author
             from task_log l left join tasks t on t.id = l.task_id
             where l.list_id = $1 order by l.id desc limit $2",
            )
            .bind(row.id)
            .bind(LOG_IN_DETAIL)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .map(|(at, reference, kind, text, author)| TaskLogEntry {
                at,
                reference,
                kind,
                text,
                author,
            })
            .collect();
        log.reverse();
        let counts = count(&tasks);
        Ok(TaskListDetail {
            summary: summary(&row, counts),
            description: row.description,
            rules: row.rules,
            tasks,
            log,
            report: row.report,
        })
    }

    /// Hands out a task: the one this session already holds, or the next takeable one. Without
    /// a list name, the project must have exactly one open list (or the session works on one).
    pub async fn next_task(
        &self,
        author: &str,
        project: &str,
        name: Option<&str>,
        session: Option<&str>,
    ) -> Result<NextTask, StoreError> {
        let name = match name.map(str::trim).filter(|n| !n.is_empty()) {
            Some(name) => name.to_owned(),
            None => self.pick_list(project, session).await?,
        };
        let claimer = session.unwrap_or(author);
        let mut tx = self.pool.begin().await?;
        let list = open_list_for_update(&mut tx, self.tenant()?, project, &name).await?;

        let held: Option<TaskRow> = sqlx::query_as(sql!(
            "update tasks t set lease_until = now() + interval '{LEASE}', updated_at = now(),
                 {ACCRUE}
             where t.list_id = $1 and t.status = 'in_progress' and t.claimed_by = $2
               and t.id = (select id from tasks where list_id = $1 and status = 'in_progress'
                           and claimed_by = $2 order by position limit 1)
             returning {TASK_COLUMNS}"
        ))
        .bind(list.id)
        .bind(claimer)
        .fetch_optional(&mut *tx)
        .await?;
        let (task, resumed) = match held {
            Some(row) => (Some(row), true),
            None => {
                let taken: Option<TaskRow> = sqlx::query_as(sql!(
                    "update tasks t set status = 'in_progress', claimed_by = $2,
                         lease_until = now() + interval '{LEASE}', started_at = now(),
                         active_at = now(), updated_at = now()
                     where t.id = (select t.id from tasks t
                                   where t.list_id = $1 and {TAKEABLE}
                                   order by t.position limit 1 for update skip locked)
                     returning {TASK_COLUMNS}"
                ))
                .bind(list.id)
                .bind(claimer)
                .fetch_optional(&mut *tx)
                .await?;
                if let Some(row) = &taken {
                    log_for(
                        &mut tx,
                        list.id,
                        Some(row.id),
                        "started",
                        &format!("Taken by {claimer}."),
                        author,
                        session,
                    )
                    .await?;
                }
                (taken, false)
            }
        };

        let (description, rules) = if task.is_some() {
            let seen: Option<i32> =
                match session {
                    Some(session) => sqlx::query_scalar(
                        "select version from task_list_readers where list_id = $1 and session = $2",
                    )
                    .bind(list.id)
                    .bind(session)
                    .fetch_optional(&mut *tx)
                    .await?,
                    None => None,
                };
            // A resumed task may follow a lost answer or a compacted context, so the list's
            // description and rules come along again.
            if seen == Some(list.description_version) && !resumed {
                (None, None)
            } else {
                if let Some(session) = session {
                    sqlx::query(
                        "insert into task_list_readers (list_id, session, version)
                         values ($1, $2, $3)
                         on conflict (list_id, session) do update set version = excluded.version",
                    )
                    .bind(list.id)
                    .bind(session)
                    .bind(list.description_version)
                    .execute(&mut *tx)
                    .await?;
                }
                (Some(list.description.clone()), Some(list.rules.clone()))
            }
        } else {
            (None, None)
        };
        tx.commit().await?;

        let task = task.map(TaskRow::into_task).transpose()?;
        let (waiting, blocked) = if task.is_none() {
            self.waiting_and_blocked(list.id).await?
        } else {
            (Vec::new(), Vec::new())
        };
        let counts = self.task_counts(list.id).await?;
        Ok(NextTask {
            list: summary(&list, counts),
            task,
            resumed,
            description,
            rules,
            waiting,
            blocked,
        })
    }

    /// Records how a task ended. Only the agent holding it may finish it; `done` needs one piece
    /// of evidence per criterion, the other outcomes a note.
    pub async fn finish_task(
        &self,
        author: &str,
        project: &str,
        name: &str,
        reference: &str,
        session: Option<&str>,
        finish: FinishTask,
    ) -> Result<Task, StoreError> {
        let claimer = session.unwrap_or(author);
        let note = finish.note.trim().to_owned();
        let result = finish.result.trim().to_owned();
        let evidence = finish
            .evidence
            .iter()
            .map(|e| e.trim().to_owned())
            .collect::<Vec<_>>();
        match finish.status {
            TaskStatus::Done => {}
            TaskStatus::NeedsInput | TaskStatus::Failed if note.is_empty() => {
                return Err(StoreError::Invalid(
                    "say in `note` what the user should decide, or why the task failed".into(),
                ));
            }
            TaskStatus::NeedsInput | TaskStatus::Failed => {}
            TaskStatus::Open | TaskStatus::InProgress => {
                return Err(StoreError::Invalid(
                    "status must be done, needs_input or failed".into(),
                ));
            }
        }

        let mut tx = self.pool.begin().await?;
        let list = open_list_for_update(&mut tx, self.tenant()?, project, name).await?;
        let current: TaskRow = task_row(&mut tx, list.id, reference).await?;
        if current.status != "in_progress" {
            return Err(StoreError::Invalid(if current.status == "open" {
                format!("task `{reference}` is open, not taken; take it with `next_task` first")
            } else {
                format!(
                    "task `{reference}` is already {}; nothing to finish. Go on with `next_task`",
                    current.status.replace('_', " ")
                )
            }));
        }
        let lease_running = current.lease_until.is_some_and(|until| until > Utc::now());
        if current.claimed_by.as_deref() != Some(claimer) && lease_running {
            return Err(StoreError::Invalid(format!(
                "task `{reference}` is held by `{}`; finish your own task or take the next one",
                current.claimed_by.unwrap_or_default()
            )));
        }
        if finish.status == TaskStatus::Done {
            let missing: Vec<String> = current
                .criteria
                .iter()
                .enumerate()
                .filter(|(i, _)| evidence.get(*i).is_none_or(String::is_empty))
                .map(|(i, criterion)| format!("{}. {criterion}", i + 1))
                .collect();
            if !missing.is_empty() || evidence.len() > current.criteria.len() {
                return Err(StoreError::Invalid(format!(
                    "`done` needs exactly one piece of evidence per criterion, in order; \
                     missing for:\n{}",
                    if missing.is_empty() {
                        "(too many pieces given)".to_owned()
                    } else {
                        missing.join("\n")
                    }
                )));
            }
        }

        let row: TaskRow = sqlx::query_as(sql!(
            "update tasks t set status = $2, note = $3,
                 result = case when $4 = '' then t.result else $4 end,
                 evidence = case when $2 = 'done' then $5 else t.evidence end,
                 claimed_by = $6, lease_until = null, finished_at = now(),
                 {ACCRUE}, updated_at = now()
             where t.id = $1
             returning {TASK_COLUMNS}"
        ))
        .bind(current.id)
        .bind(finish.status.as_str())
        .bind(&note)
        .bind(&result)
        .bind(&evidence)
        .bind(claimer)
        .fetch_one(&mut *tx)
        .await?;
        let text = match finish.status {
            TaskStatus::Done if !result.is_empty() => first_line(&result, 300),
            TaskStatus::Done => "Done.".to_owned(),
            _ => first_line(&note, 300),
        };
        log_for(
            &mut tx,
            list.id,
            Some(row.id),
            finish.status.as_str(),
            &text,
            author,
            session,
        )
        .await?;
        tx.commit().await?;
        row.into_task()
    }

    /// Writes a line into a list's log, optionally about one task, and keeps that task
    /// reserved for its agent.
    /// Changes the title, description or rules of an open list and notes the change in its log.
    pub async fn update_task_list(
        &self,
        author: &str,
        project: &str,
        name: &str,
        update: UpdateTaskList,
    ) -> Result<TaskListDetail, StoreError> {
        let title = update.title.map(|t| t.trim().to_owned());
        if title.as_deref() == Some("") {
            return Err(StoreError::Invalid("the title must not be empty".into()));
        }
        let description = update.description.map(|d| d.trim().to_owned());
        let rules = update.rules.map(|r| r.trim().to_owned());
        let mut tx = self.pool.begin().await?;
        let list = open_list_for_update(&mut tx, self.tenant()?, project, name).await?;
        let mut changed = Vec::new();
        if title.as_ref().is_some_and(|t| *t != list.title) {
            changed.push("title");
        }
        if description.as_ref().is_some_and(|d| *d != list.description) {
            changed.push("description");
        }
        if rules.as_ref().is_some_and(|r| *r != list.rules) {
            changed.push("rules");
        }
        if !changed.is_empty() {
            sqlx::query(
                "update task_lists set title = coalesce($2, title),
                     description = coalesce($3, description), rules = coalesce($4, rules),
                     description_version = description_version + case when $5 then 1 else 0 end
                 where id = $1",
            )
            .bind(list.id)
            .bind(title)
            .bind(description)
            .bind(rules)
            .bind(changed.iter().any(|c| *c != "title"))
            .execute(&mut *tx)
            .await?;
            let text = format!("Changed the {}.", changed.join(" and the "));
            log(&mut tx, list.id, None, "edited", &text, author).await?;
        }
        tx.commit().await?;
        self.task_list(project, name).await
    }

    pub async fn note_task(
        &self,
        author: &str,
        project: &str,
        name: &str,
        reference: Option<&str>,
        text: &str,
    ) -> Result<(), StoreError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(StoreError::Invalid("the note is empty".into()));
        }
        let mut tx = self.pool.begin().await?;
        let list = open_list_for_update(&mut tx, self.tenant()?, project, name).await?;
        let task_id = match reference {
            Some(reference) => {
                let row = task_row(&mut tx, list.id, reference).await?;
                sqlx::query(sql!(
                    "update tasks t set lease_until = now() + interval '{LEASE}', {ACCRUE}
                     where t.id = $1 and t.status = 'in_progress'"
                ))
                .bind(row.id)
                .execute(&mut *tx)
                .await?;
                Some(row.id)
            }
            None => None,
        };
        log(&mut tx, list.id, task_id, "note", text, author).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Gives a parked or failed task the user's answer and puts it back into the list.
    pub async fn answer_task(
        &self,
        author: &str,
        project: &str,
        name: &str,
        reference: &str,
        answer: &str,
    ) -> Result<Task, StoreError> {
        let answer = answer.trim();
        if answer.is_empty() {
            return Err(StoreError::Invalid("the answer is empty".into()));
        }
        let mut tx = self.pool.begin().await?;
        let list = open_list_for_update(&mut tx, self.tenant()?, project, name).await?;
        let current = task_row(&mut tx, list.id, reference).await?;
        if current.status != "needs_input" && current.status != "failed" {
            return Err(StoreError::Invalid(format!(
                "task `{reference}` is {}; only a task waiting for the user or a failed one \
                 can be answered",
                current.status
            )));
        }
        let row: TaskRow = sqlx::query_as(sql!(
            "update tasks t set status = 'open', answer = $2, lease_until = null,
                 active_at = null, updated_at = now()
             where t.id = $1
             returning {TASK_COLUMNS}"
        ))
        .bind(current.id)
        .bind(answer)
        .fetch_one(&mut *tx)
        .await?;
        log(
            &mut tx,
            list.id,
            Some(row.id),
            "answered",
            &first_line(answer, 300),
            author,
        )
        .await?;
        tx.commit().await?;
        row.into_task()
    }

    /// Ends a list and stores its report: every task with its outcome and worked time. Open
    /// tasks may remain; the report names them.
    pub async fn close_task_list(
        &self,
        author: &str,
        project: &str,
        name: &str,
    ) -> Result<String, StoreError> {
        validate_segment(project)?;
        let mut tx = self.pool.begin().await?;
        let list: ListRow = sqlx::query_as(sql!(
            "select {LIST_COLUMNS} from task_lists
             where tenant_id = $3 and project = $1 and name = $2 for update"
        ))
        .bind(project)
        .bind(name)
        .bind(self.tenant()?)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("task list `{name}` in {project}")))?;
        if list.status == "closed" {
            return Ok(list.report.unwrap_or_default());
        }
        // Tasks still being worked on keep the time worked so far and go back to open.
        sqlx::query(sql!(
            "update tasks t set {ACCRUE}, status = 'open', claimed_by = null, lease_until = null
             where t.list_id = $1 and t.status = 'in_progress'"
        ))
        .bind(list.id)
        .execute(&mut *tx)
        .await?;
        sqlx::query("update tasks set active_at = null where list_id = $1 and status = 'open'")
            .bind(list.id)
            .execute(&mut *tx)
            .await?;
        let tasks: Vec<TaskRow> = sqlx::query_as(sql!(
            "select {TASK_COLUMNS} from tasks t where t.list_id = $1 order by t.position"
        ))
        .bind(list.id)
        .fetch_all(&mut *tx)
        .await?;
        let tasks = tasks_from(tasks)?;
        let report = report(&TaskListDetail {
            summary: summary(&list, count(&tasks)),
            description: list.description.clone(),
            rules: list.rules.clone(),
            tasks,
            log: Vec::new(),
            report: None,
        });
        sqlx::query(
            "update task_lists set status = 'closed', report = $2, closed_at = now()
             where id = $1",
        )
        .bind(list.id)
        .bind(&report)
        .execute(&mut *tx)
        .await?;
        log(&mut tx, list.id, None, "closed", "Closed.", author).await?;
        tx.commit().await?;
        Ok(report)
    }

    /// Whether a session may stop: not while it holds a task, and not while a list it worked
    /// on with autopilot has tasks ready to take.
    pub async fn stop_check(&self, project: &str, session: &str) -> Result<StopCheck, StoreError> {
        validate_segment(project)?;
        let lists: Vec<(Uuid, String)> = sqlx::query_as(
            "select l.id, l.name from task_lists l
             where l.tenant_id = $3 and l.project = $1 and l.status = 'open' and l.autopilot
               and exists (select 1 from tasks t where t.list_id = l.id and t.claimed_by = $2)
             order by l.created_at",
        )
        .bind(project)
        .bind(session)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        let ids: Vec<Uuid> = lists.iter().map(|l| l.0).collect();
        // Only what this session did counts; others working on the list do not move it.
        let progress: i64 = sqlx::query_scalar(
            "select count(*) from task_log where list_id = any($1) and session = $2",
        )
        .bind(&ids)
        .bind(session)
        .fetch_one(&self.pool)
        .await?;

        for (id, name) in &lists {
            // A session that ends a turn while holding a task is working on it.
            let held: Option<String> = sqlx::query_scalar(sql!(
                "update tasks t set {ACCRUE}
                 where t.id = (select id from tasks
                               where list_id = $1 and status = 'in_progress' and claimed_by = $2
                               order by position limit 1)
                 returning t.ref"
            ))
            .bind(id)
            .bind(session)
            .fetch_optional(&self.pool)
            .await?;
            if let Some(reference) = held {
                return Ok(StopCheck {
                    reason: Some(format!(
                        "Task `{reference}` of list `{name}` is still in progress. Finish it with \
                         `finish_task` (done, needs_input or failed), then continue with \
                         `next_task` (session `{session}`) without asking the user."
                    )),
                    progress,
                });
            }
            let ready: i64 = sqlx::query_scalar(sql!(
                "select count(*) from tasks t where t.list_id = $1 and {TAKEABLE}"
            ))
            .bind(id)
            .fetch_one(&self.pool)
            .await?;
            if ready > 0 {
                return Ok(StopCheck {
                    reason: Some(format!(
                        "List `{name}` has {ready} more task(s) ready. Continue with `next_task` \
                         (list `{name}`, session `{session}`) without asking the user. Stop \
                         only when nothing is left to take or every remaining task waits for \
                         the user; then ask all open questions at once."
                    )),
                    progress,
                });
            }
        }
        Ok(StopCheck {
            reason: None,
            progress,
        })
    }

    /// Lines about the open lists of a project for the briefing.
    /// Reference and title of the task `next_task` would hand out next in a list.
    pub(crate) async fn next_takeable(
        &self,
        project: &str,
        list: &str,
    ) -> Result<Option<(String, String)>, StoreError> {
        Ok(sqlx::query_as(sql!(
            "select t.ref, t.title from tasks t
             join task_lists l on l.id = t.list_id
             where l.tenant_id = $3 and l.project = $1 and l.name = $2 and {TAKEABLE}
             order by t.position limit 1"
        ))
        .bind(project)
        .bind(list)
        .bind(self.tenant()?)
        .fetch_optional(&self.pool)
        .await?)
    }

    pub(crate) async fn task_briefing(&self, project: &str) -> Result<String, StoreError> {
        let lists = self.task_lists(project, false).await?;
        if lists.is_empty() {
            return Ok(String::new());
        }
        let mut out = String::from("\n## Task lists\n\n");
        for list in &lists {
            let next = self.next_takeable(project, &list.name).await?;
            let _ = write!(
                out,
                "- `{}` {}: {}",
                list.name,
                list.title,
                list.counts.line()
            );
            if let Some((reference, title)) = next {
                let _ = write!(out, "; next: {reference} {title}");
            }
            out.push('\n');
        }
        out.push_str(
            "\nWork through a list with `next_task` and `finish_task`, one task after the other, \
             without asking whether to go on. Pass the session id as `session`.\n",
        );
        Ok(out)
    }

    async fn pick_list(&self, project: &str, session: Option<&str>) -> Result<String, StoreError> {
        validate_segment(project)?;
        if let Some(session) = session {
            // The list the session works on, as long as it holds a task there or the list still
            // has tasks to take.
            let held: Option<String> = sqlx::query_scalar(sql!(
                "select l.name from task_lists l join tasks h on h.list_id = l.id
                 where l.tenant_id = $3 and l.project = $1 and l.status = 'open'
                   and h.claimed_by = $2
                   and (h.status = 'in_progress'
                        or exists (select 1 from tasks t where t.list_id = l.id and {TAKEABLE}))
                 order by h.updated_at desc limit 1"
            ))
            .bind(project)
            .bind(session)
            .bind(self.tenant()?)
            .fetch_optional(&self.pool)
            .await?;
            if let Some(name) = held {
                return Ok(name);
            }
        }
        let lists: Vec<(String, bool)> = sqlx::query_as(sql!(
            "select l.name, exists (select 1 from tasks t where t.list_id = l.id and {TAKEABLE})
             from task_lists l where l.tenant_id = $2 and l.project = $1 and l.status = 'open'
             order by l.created_at"
        ))
        .bind(project)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        let with_work: Vec<&String> = lists.iter().filter(|l| l.1).map(|l| &l.0).collect();
        if let [(name, _)] = lists.as_slice() {
            return Ok(name.clone());
        }
        match with_work.as_slice() {
            _ if lists.is_empty() => {
                Err(StoreError::NotFound(format!("open task list in {project}")))
            }
            [name] => Ok((*name).clone()),
            [] => Err(StoreError::Invalid(format!(
                "no open task list of {project} has tasks to take; name one of: {}",
                lists
                    .iter()
                    .map(|l| l.0.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
            _ => Err(StoreError::Invalid(format!(
                "{project} has several open task lists with tasks to take; name one of: {}",
                with_work
                    .iter()
                    .map(|n| n.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }

    async fn list_row(&self, project: &str, name: &str) -> Result<ListRow, StoreError> {
        validate_segment(project)?;
        sqlx::query_as(sql!(
            "select {LIST_COLUMNS} from task_lists
             where tenant_id = $3 and project = $1 and name = $2"
        ))
        .bind(project)
        .bind(name)
        .bind(self.tenant()?)
        .fetch_optional(&self.pool)
        .await?
        .ok_or_else(|| StoreError::NotFound(format!("task list `{name}` in {project}")))
    }

    async fn task_counts(&self, list_id: Uuid) -> Result<TaskCounts, StoreError> {
        let rows: Vec<(String, i64)> =
            sqlx::query_as("select status, count(*) from tasks where list_id = $1 group by status")
                .bind(list_id)
                .fetch_all(&self.pool)
                .await?;
        let mut counts = TaskCounts::default();
        for (status, n) in rows {
            match status.as_str() {
                "open" => counts.open = n,
                "in_progress" => counts.in_progress = n,
                "done" => counts.done = n,
                "needs_input" => counts.needs_input = n,
                "failed" => counts.failed = n,
                _ => {}
            }
        }
        Ok(counts)
    }

    async fn waiting_and_blocked(
        &self,
        list_id: Uuid,
    ) -> Result<(Vec<Task>, Vec<BlockedTask>), StoreError> {
        let rows: Vec<TaskRow> = sqlx::query_as(sql!(
            "select {TASK_COLUMNS} from tasks t
             where t.list_id = $1 and t.status in ('needs_input', 'open')
             order by t.position"
        ))
        .bind(list_id)
        .fetch_all(&self.pool)
        .await?;
        let done: HashSet<String> =
            sqlx::query_scalar("select ref from tasks where list_id = $1 and status = 'done'")
                .bind(list_id)
                .fetch_all(&self.pool)
                .await?
                .into_iter()
                .collect();
        let mut waiting = Vec::new();
        let mut blocked = Vec::new();
        for task in tasks_from(rows)? {
            if task.status == TaskStatus::NeedsInput {
                waiting.push(task);
            } else {
                let waiting_for: Vec<String> = task
                    .depends_on
                    .iter()
                    .filter(|dep| !done.contains(*dep))
                    .cloned()
                    .collect();
                if !waiting_for.is_empty() {
                    blocked.push(BlockedTask {
                        reference: task.reference,
                        title: task.title,
                        waiting_for,
                    });
                }
            }
        }
        Ok((waiting, blocked))
    }
}

fn summary(row: &ListRow, counts: TaskCounts) -> TaskListSummary {
    TaskListSummary {
        project: row.project.clone(),
        name: row.name.clone(),
        title: row.title.clone(),
        status: row.status.clone(),
        autopilot: row.autopilot,
        counts,
        created_by: row.created_by.clone(),
        created_at: row.created_at,
        closed_at: row.closed_at,
    }
}

fn count(tasks: &[Task]) -> TaskCounts {
    let mut counts = TaskCounts::default();
    for task in tasks {
        match task.status {
            TaskStatus::Open => counts.open += 1,
            TaskStatus::InProgress => counts.in_progress += 1,
            TaskStatus::Done => counts.done += 1,
            TaskStatus::NeedsInput => counts.needs_input += 1,
            TaskStatus::Failed => counts.failed += 1,
        }
    }
    counts
}

/// The final report of a list in Markdown.
fn report(detail: &TaskListDetail) -> String {
    let summary = &detail.summary;
    let mut out = format!(
        "# {}\n\nList `{}` of {}: {}.\n",
        summary.title,
        summary.name,
        summary.project,
        summary.counts.line()
    );
    let worked: i64 = detail.tasks.iter().map(|t| t.worked_seconds).sum();
    if worked > 0 {
        let _ = writeln!(out, "Active: about {} min.", (worked + 30) / 60);
    }
    for task in &detail.tasks {
        let _ = write!(out, "\n## {} ({})\n", task.label(), task.status);
        if task.worked_seconds > 0 {
            let _ = writeln!(
                out,
                "\nActive about {} min.",
                (task.worked_seconds + 30) / 60
            );
        }
        if !task.result.is_empty() {
            let result: String = task.result.chars().take(REPORT_RESULT_CHARS).collect();
            let _ = writeln!(out, "\n{result}");
        }
        if !task.note.is_empty() {
            let _ = writeln!(out, "\nNote: {}", task.note);
        }
    }
    out
}

async fn open_list_for_update(
    tx: &mut Transaction<'_, Postgres>,
    tenant: Uuid,
    project: &str,
    name: &str,
) -> Result<ListRow, StoreError> {
    validate_segment(project)?;
    let row: ListRow = sqlx::query_as(sql!(
        "select {LIST_COLUMNS} from task_lists
         where tenant_id = $3 and project = $1 and name = $2 for update"
    ))
    .bind(project)
    .bind(name)
    .bind(tenant)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| StoreError::NotFound(format!("task list `{name}` in {project}")))?;
    if row.status != "open" {
        return Err(StoreError::Invalid(format!("task list `{name}` is closed")));
    }
    Ok(row)
}

async fn task_row(
    tx: &mut Transaction<'_, Postgres>,
    list_id: Uuid,
    reference: &str,
) -> Result<TaskRow, StoreError> {
    sqlx::query_as(sql!(
        "select {TASK_COLUMNS} from tasks t where t.list_id = $1 and t.ref = $2 for update"
    ))
    .bind(list_id)
    .bind(reference.trim())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| StoreError::NotFound(format!("task `{reference}`")))
}

async fn insert_tasks(
    tx: &mut Transaction<'_, Postgres>,
    list_id: Uuid,
    first_position: i32,
    tasks: &[PreparedTask],
    existing: &HashMap<String, (Uuid, Vec<String>)>,
) -> Result<(), StoreError> {
    let ids: HashMap<&str, Uuid> = existing
        .iter()
        .map(|(r, (id, _))| (r.as_str(), *id))
        .chain(tasks.iter().map(|t| (t.reference.as_str(), t.id)))
        .collect();
    for (offset, task) in tasks.iter().enumerate() {
        let depends_on: Vec<Uuid> = task
            .depends_on
            .iter()
            .filter_map(|r| ids.get(r.as_str()).copied())
            .collect();
        sqlx::query(
            "insert into tasks (id, list_id, position, ref, title, body, criteria, depends_on)
             values ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(task.id)
        .bind(list_id)
        .bind(first_position + i32::try_from(offset).unwrap_or(i32::MAX))
        .bind(&task.reference)
        .bind(&task.title)
        .bind(&task.body)
        .bind(&task.criteria)
        .bind(&depends_on)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
