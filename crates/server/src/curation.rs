//! Looking after entries: listings with their status, versions, and relations set or removed
//! without rewriting an entry.

use agent_memory_core::{
    EntryFilter, EntryListing, EntryVersion, Kind, RelationChange, RelationKind, project_of,
    validate_segment,
};
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::store::{Store, StoreError, supersedes_cycle, supersedes_cycle_error};

const LISTING_LIMIT: i64 = 1000;

#[derive(sqlx::FromRow)]
struct ListingRow {
    path: String,
    kind: String,
    summary: String,
    tags: Vec<String>,
    author: String,
    version: i32,
    updated_at: DateTime<Utc>,
    valid_until: Option<DateTime<Utc>>,
    expired: bool,
    superseded_by: Vec<String>,
}

#[derive(sqlx::FromRow)]
struct VersionRow {
    version: i32,
    kind: String,
    summary: String,
    overview: Option<String>,
    body: String,
    tags: Vec<String>,
    valid_until: Option<DateTime<Utc>>,
    author: String,
    changed_at: DateTime<Utc>,
}

fn kind_of(path: &str, kind: &str) -> Result<Kind, StoreError> {
    kind.parse()
        .map_err(|e| StoreError::Invalid(format!("stored entry {path}: {e}")))
}

impl Store {
    /// Entries of a project with their status, newest first. Sessions and the working state are
    /// left out.
    pub async fn browse_entries(
        &self,
        project: &str,
        kind: Option<Kind>,
        filter: EntryFilter,
    ) -> Result<Vec<EntryListing>, StoreError> {
        validate_segment(project)?;
        let filter = match filter {
            EntryFilter::Current => "current",
            EntryFilter::Expired => "expired",
            EntryFilter::Superseded => "superseded",
            EntryFilter::All => "all",
        };
        let rows: Vec<ListingRow> = sqlx::query_as(
            "select * from (
                 select e.path, e.kind, e.summary, e.tags, e.author, e.version, e.updated_at,
                        e.valid_until,
                        coalesce(e.valid_until <= now(), false) as expired,
                        array(select f.path from relations r join entries f on f.id = r.from_id
                              where r.to_id = e.id and r.kind = 'supersedes'
                                and (f.valid_until is null or f.valid_until > now())
                              order by f.path) as superseded_by
                 from entries e
                 where e.tenant_id = $5 and e.project = $1 and e.kind not in ('session', 'state')
                   and ($2::text is null or e.kind = $2)
             ) l
             where case $3
                       when 'current' then not l.expired and cardinality(l.superseded_by) = 0
                       when 'expired' then l.expired
                       when 'superseded' then cardinality(l.superseded_by) > 0
                       else true
                   end
             order by l.updated_at desc
             limit $4",
        )
        .bind(project)
        .bind(kind.map(Kind::as_str))
        .bind(filter)
        .bind(LISTING_LIMIT)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(EntryListing {
                    kind: kind_of(&row.path, &row.kind)?,
                    path: row.path,
                    summary: row.summary,
                    tags: row.tags,
                    author: row.author,
                    version: row.version,
                    updated_at: row.updated_at,
                    valid_until: row.valid_until,
                    expired: row.expired,
                    superseded_by: row.superseded_by,
                })
            })
            .collect()
    }

    /// Every version of an entry, the current one first.
    pub async fn entry_versions(&self, path: &str) -> Result<Vec<EntryVersion>, StoreError> {
        let id = self.entry_id(path).await?;
        let rows: Vec<VersionRow> = sqlx::query_as(
            "select version, kind, summary, overview, body, tags, valid_until, author,
                    updated_at as changed_at
             from entries where id = $1
             union all
             select version, kind, summary, overview, body, tags, valid_until, author, changed_at
             from entry_versions where entry_id = $1
             order by version desc",
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(EntryVersion {
                    kind: kind_of(path, &row.kind)?,
                    version: row.version,
                    summary: row.summary,
                    overview: row.overview,
                    body: row.body,
                    tags: row.tags,
                    valid_until: row.valid_until,
                    author: row.author,
                    changed_at: row.changed_at,
                })
            })
            .collect()
    }

    /// Adds a relation between two existing entries. Adding one that exists changes nothing.
    pub async fn relate(&self, change: &RelationChange) -> Result<(), StoreError> {
        if change.from == change.to {
            return Err(StoreError::Invalid(
                "an entry cannot relate to itself".into(),
            ));
        }
        let from = self.entry_id(&change.from).await?;
        let to = self.entry_id(&change.to).await?;
        if change.kind == RelationKind::Supersedes && supersedes_cycle(&self.pool, from, to).await?
        {
            return Err(supersedes_cycle_error(&change.from, &change.to));
        }
        sqlx::query(
            "insert into relations (from_id, to_id, kind, tenant_id) values ($1, $2, $3, $4)
             on conflict do nothing",
        )
        .bind(from)
        .bind(to)
        .bind(change.kind.as_str())
        .bind(self.tenant()?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Removes a relation between two entries.
    pub async fn unrelate(&self, change: &RelationChange) -> Result<(), StoreError> {
        let from = self.entry_id(&change.from).await?;
        let to = self.entry_id(&change.to).await?;
        let removed =
            sqlx::query("delete from relations where from_id = $1 and to_id = $2 and kind = $3")
                .bind(from)
                .bind(to)
                .bind(change.kind.as_str())
                .execute(&self.pool)
                .await?
                .rows_affected();
        if removed == 0 {
            return Err(StoreError::NotFound(format!(
                "relation `{}` {} `{}`",
                change.from,
                change.kind.as_str(),
                change.to
            )));
        }
        Ok(())
    }

    async fn entry_id(&self, path: &str) -> Result<Uuid, StoreError> {
        project_of(path)?;
        sqlx::query_scalar("select id from entries where tenant_id = $2 and path = $1")
            .bind(path)
            .bind(self.tenant()?)
            .fetch_optional(&self.pool)
            .await?
            .ok_or_else(|| StoreError::NotFound(format!("entry `{path}`")))
    }
}

#[cfg(test)]
mod tests;
