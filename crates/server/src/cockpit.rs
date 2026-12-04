//! The page of one project: working state, what waits, counts and recent changes in one answer.

use agent_memory_core::{
    Cockpit, EntryCounts, EntryFilter, ListProgress, NextTask, SessionCounts, SkillChange,
    SkillCounts, TaskTotals, validate_segment,
};
use chrono::{DateTime, Utc};

use crate::store::{CURRENT_ENTRY, Store, StoreError};

/// Entries listed under "recent".
const RECENT_ENTRIES: usize = 8;

impl Store {
    pub async fn cockpit(&self, project: &str) -> Result<Cockpit, StoreError> {
        validate_segment(project)?;
        let state = self.state(project).await?;
        let waiting = self.waiting_tasks("needs_input", Some(project)).await?;
        let failed = self.waiting_tasks("failed", Some(project)).await?;
        let active = self.active_tasks(Some(project)).await?;

        let tenant = self.tenant()?;
        let kinds: Vec<(String, i64)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "select e.kind, count(*) from entries e
             where e.tenant_id = $2 and e.project = $1 and {CURRENT_ENTRY}
             group by e.kind order by e.kind"
        )))
        .bind(project)
        .bind(tenant)
        .fetch_all(&self.pool)
        .await?;
        let expiring: i64 = sqlx::query_scalar(
            "select count(*) from entries
             where tenant_id = $2 and project = $1 and kind not in ('session', 'state')
               and valid_until > now() and valid_until <= now() + interval '7 days'",
        )
        .bind(project)
        .bind(tenant)
        .fetch_one(&self.pool)
        .await?;
        let entries = EntryCounts {
            total: kinds.iter().map(|(_, n)| n).sum(),
            by_kind: kinds.into_iter().collect(),
            expiring,
        };

        let (done, total, open_lists, closed_lists): (i64, i64, i64, i64) = sqlx::query_as(
            "select (select count(*) from tasks t join task_lists l on l.id = t.list_id
                     where l.tenant_id = $2 and l.project = $1 and l.status = 'open'
                       and t.status = 'done'),
                    (select count(*) from tasks t join task_lists l on l.id = t.list_id
                     where l.tenant_id = $2 and l.project = $1 and l.status = 'open'),
                    (select count(*) from task_lists
                     where tenant_id = $2 and project = $1 and status = 'open'),
                    (select count(*) from task_lists
                     where tenant_id = $2 and project = $1 and status = 'closed')",
        )
        .bind(project)
        .bind(tenant)
        .fetch_one(&self.pool)
        .await?;
        let tasks = TaskTotals {
            done,
            total,
            open_lists,
            closed_lists,
        };

        let mut task_lists = Vec::new();
        for list in self.task_lists(project, false).await? {
            let (worked_seconds, next): (i64, Option<(String, String)>) = {
                let worked: i64 = sqlx::query_scalar(
                    "select coalesce(sum(t.worked_seconds), 0)::bigint
                     from tasks t join task_lists l on l.id = t.list_id
                     where l.tenant_id = $3 and l.project = $1 and l.name = $2",
                )
                .bind(project)
                .bind(&list.name)
                .bind(tenant)
                .fetch_one(&self.pool)
                .await?;
                let next = self.next_takeable(project, &list.name).await?;
                (worked, next)
            };
            task_lists.push(ListProgress {
                list,
                worked_seconds,
                next: next.map(|(reference, title)| NextTask { reference, title }),
            });
        }

        let (own, global): (i64, i64) = sqlx::query_as(
            "select count(*) filter (where project = $1), count(*) filter (where project is null)
             from skills where tenant_id = $2 and removed_at is null",
        )
        .bind(project)
        .bind(tenant)
        .fetch_one(&self.pool)
        .await?;
        let latest: Option<(String, i32, DateTime<Utc>)> = sqlx::query_as(
            "select name, version, updated_at from skills
             where tenant_id = $2 and removed_at is null and (project = $1 or project is null)
             order by updated_at desc limit 1",
        )
        .bind(project)
        .bind(tenant)
        .fetch_optional(&self.pool)
        .await?;
        let skills = SkillCounts {
            project: own,
            global,
            latest: latest.map(|(name, version, updated_at)| SkillChange {
                name,
                version,
                updated_at,
            }),
        };

        let (total, running): (i64, i64) = sqlx::query_as(
            "select count(*),
                    count(*) filter (where ended_at is null
                                     and started_at >= now() - interval '12 hours')
             from sessions where tenant_id = $2 and project = $1",
        )
        .bind(project)
        .bind(tenant)
        .fetch_one(&self.pool)
        .await?;
        let sessions = SessionCounts {
            total,
            running,
            uncondensed: self.sessions_to_condense(project).await?,
        };

        let graph = self.graph_status(project).await?;
        let mut recent = self.browse_entries(project, None, EntryFilter::All).await?;
        recent.truncate(RECENT_ENTRIES);

        Ok(Cockpit {
            project: project.to_owned(),
            state,
            waiting,
            failed,
            active,
            entries,
            tasks,
            task_lists,
            skills,
            sessions,
            graph,
            recent,
            condense: self
                .condense_requests(Some(project), crate::condense::RECENT_REQUESTS)
                .await?,
        })
    }
}

#[cfg(test)]
mod tests;
