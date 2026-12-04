//! Skills: saving versions, reading, listing and searching.

use agent_memory_core::skills::{
    SaveSkill, Skill, SkillError, SkillFile, SkillSummary, SkillVersion, skill_hash, validate_skill,
};
use agent_memory_core::validate_segment;
use std::fmt::Write as _;

use chrono::{DateTime, Utc};
use pgvector::Vector;
use sqlx::types::Json;
use uuid::Uuid;

use crate::store::{Store, StoreError, exact_filtered_scan};

const DEFAULT_SEARCH_LIMIT: i64 = 10;
const BRIEFING_SKILLS_CHARS: usize = 3000;
const BRIEFING_DESCRIPTION_CHARS: usize = 250;

/// Cuts text to at most `max` characters, ending with an ellipsis when cut.
fn shorten(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let cut: String = text.chars().take(max.saturating_sub(1)).collect();
    format!("{}…", cut.trim_end())
}

impl From<SkillError> for StoreError {
    fn from(error: SkillError) -> Self {
        match error {
            SkillError::Invalid(message) => StoreError::Invalid(message),
        }
    }
}

#[derive(sqlx::FromRow)]
struct SkillRow {
    project: Option<String>,
    name: String,
    description: String,
    version: i32,
    hash: String,
    files: Json<Vec<SkillFile>>,
    author: String,
    updated_at: DateTime<Utc>,
}

impl From<SkillRow> for Skill {
    fn from(row: SkillRow) -> Self {
        Skill {
            project: row.project,
            name: row.name,
            description: row.description,
            version: row.version,
            hash: row.hash,
            files: row.files.0,
            author: row.author,
            updated_at: row.updated_at,
        }
    }
}

#[derive(sqlx::FromRow)]
struct VersionRow {
    version: i32,
    description: String,
    hash: String,
    files: Json<Vec<SkillFile>>,
    author: String,
    changed_at: DateTime<Utc>,
    current: bool,
}

#[derive(sqlx::FromRow)]
struct SummaryRow {
    project: Option<String>,
    name: String,
    description: String,
    version: i32,
    hash: String,
    updated_at: DateTime<Utc>,
}

impl From<SummaryRow> for SkillSummary {
    fn from(row: SummaryRow) -> Self {
        SkillSummary {
            project: row.project,
            name: row.name,
            description: row.description,
            version: row.version,
            hash: row.hash,
            updated_at: row.updated_at,
        }
    }
}

fn check_project(project: Option<&str>) -> Result<(), StoreError> {
    if let Some(project) = project {
        validate_segment(project)?;
    }
    Ok(())
}

fn scope(project: Option<&str>) -> String {
    project.map_or_else(|| "global".to_owned(), |p| format!("project {p}"))
}

impl Store {
    /// Saves a skill as a new version. Identical files keep the current version; returns the
    /// skill and whether a new version was written.
    pub async fn save_skill(
        &self,
        author: &str,
        mut request: SaveSkill,
    ) -> Result<(Skill, bool), StoreError> {
        request
            .files
            .iter_mut()
            .for_each(SkillFile::encode_if_binary);
        let project = request.project.as_deref();
        if project.is_some_and(|p| p.trim().is_empty()) {
            return Err(StoreError::Invalid(
                "project must not be empty; leave it out for a global skill".into(),
            ));
        }
        check_project(project)?;
        let description = validate_skill(&request.name, &request.files)?;
        let hash = skill_hash(&request.files)?;

        let tenant = self.tenant()?;
        let mut tx = self.pool.begin().await?;
        let current: Option<(Uuid, i32, String, bool)> = sqlx::query_as(
            "select id, version, hash, removed_at is not null from skills
             where tenant_id = $3 and project is not distinct from $1 and name = $2 for update",
        )
        .bind(project)
        .bind(&request.name)
        .bind(tenant)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some((_, version, current_hash, removed)) = &current {
            if *current_hash == hash && !removed {
                tx.rollback().await?;
                return Ok((self.read_skill(&request.name, project, false).await?, false));
            }
            if let Some(base) = request.base_version
                && base != *version
                && !removed
            {
                return Err(StoreError::Invalid(format!(
                    "skill `{}` ({}) is at version {version}, not {base}; somebody saved it \
                     meanwhile. Read the current version, merge your changes and save again",
                    request.name,
                    scope(project)
                )));
            }
        }

        let vector = self
            .embedder
            .embed(&[format!("{}: {description}", request.name)])
            .await?
            .pop()
            .map(Vector::from)
            .ok_or_else(|| StoreError::Invalid("no embedding for the skill".into()))?;
        let files = Json(&request.files);
        match current {
            Some((id, ..)) => {
                sqlx::query(
                    "insert into skill_versions
                         (skill_id, version, description, files, hash, author, changed_at)
                     select id, version, description, files, hash, author, updated_at
                     from skills where id = $1",
                )
                .bind(id)
                .execute(&mut *tx)
                .await?;
                sqlx::query(
                    "update skills set description = $2, files = $3, hash = $4, author = $5,
                         embedding = $6, version = version + 1, updated_at = now(),
                         removed_at = null
                     where id = $1",
                )
                .bind(id)
                .bind(&description)
                .bind(files)
                .bind(&hash)
                .bind(author)
                .bind(vector)
                .execute(&mut *tx)
                .await?;
            }
            None => {
                sqlx::query(
                    "insert into skills
                         (id, project, name, description, files, hash, author, embedding,
                          tenant_id)
                     values ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
                )
                .bind(Uuid::now_v7())
                .bind(project)
                .bind(&request.name)
                .bind(&description)
                .bind(files)
                .bind(&hash)
                .bind(author)
                .bind(vector)
                .bind(tenant)
                .execute(&mut *tx)
                .await?;
            }
        }
        tx.commit().await?;
        Ok((self.read_skill(&request.name, project, false).await?, true))
    }

    /// A skill with its files. With `fall_back`, a project's own skill comes first and a global
    /// one of the same name is used otherwise.
    pub async fn read_skill(
        &self,
        name: &str,
        project: Option<&str>,
        fall_back: bool,
    ) -> Result<Skill, StoreError> {
        check_project(project)?;
        let row: Option<SkillRow> = sqlx::query_as(
            "select project, name, description, version, hash, files, author, updated_at
             from skills
             where tenant_id = $4 and name = $1 and removed_at is null
               and (project is not distinct from $2 or ($3 and project is null))
             order by project is null
             limit 1",
        )
        .bind(name)
        .bind(project)
        .bind(fall_back)
        .bind(self.tenant()?)
        .fetch_optional(&self.pool)
        .await?;
        row.map(Skill::from)
            .ok_or_else(|| StoreError::NotFound(format!("skill `{name}` ({})", scope(project))))
    }

    /// Global skills, and those of a project if one is given.
    pub async fn list_skills(
        &self,
        project: Option<&str>,
    ) -> Result<Vec<SkillSummary>, StoreError> {
        check_project(project)?;
        let rows: Vec<SummaryRow> = sqlx::query_as(
            "select project, name, description, version, hash, updated_at from skills
             where tenant_id = $2 and removed_at is null and (project is null or project = $1)
             order by project is null, name",
        )
        .bind(project)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(SkillSummary::from).collect())
    }

    /// Finds skills by meaning and words among the global ones and those of a project.
    pub async fn search_skills(
        &self,
        query: &str,
        project: Option<&str>,
        limit: Option<u32>,
    ) -> Result<Vec<SkillSummary>, StoreError> {
        check_project(project)?;
        let query = query.trim();
        if query.is_empty() {
            return Err(StoreError::Invalid("query must not be empty".into()));
        }
        let vector = self
            .embedder
            .embed(&[query.to_owned()])
            .await?
            .pop()
            .map(Vector::from)
            .ok_or_else(|| StoreError::Invalid("no embedding for query".into()))?;
        let limit = limit.map_or(DEFAULT_SEARCH_LIMIT, |l| i64::from(l.clamp(1, 50)));
        let mut tx = self.pool.begin().await?;
        exact_filtered_scan(&mut tx).await?;
        let rows: Vec<SummaryRow> = sqlx::query_as(
            "with visible as (
                 select * from skills
                 where tenant_id = $6 and removed_at is null
                   and (project is null or project = $1)
             ),
             semantic as (
                 select id, row_number() over (order by distance) as rank
                 from (select id, embedding <=> $2 as distance from visible
                       order by distance limit 50) s
                 where distance <= $5
             ),
             lexical as (
                 select id, row_number() over (order by ts_rank_cd(search, q) desc) as rank
                 from visible, plainto_tsquery('simple', $3) q
                 where search @@ q limit 50
             )
             select s.project, s.name, s.description, s.version, s.hash, s.updated_at
             from visible s
             left join semantic se on se.id = s.id
             left join lexical le on le.id = s.id
             where se.id is not null or le.id is not null
             order by coalesce(1.0 / (60 + se.rank), 0) + coalesce(1.0 / (60 + le.rank), 0) desc,
                      s.name
             limit $4",
        )
        .bind(project)
        .bind(vector)
        .bind(query)
        .bind(limit)
        .bind(self.vector_max_distance)
        .bind(self.tenant()?)
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(rows.into_iter().map(SkillSummary::from).collect())
    }

    /// The skills section of the briefing: one line per skill an agent of the project gets, with
    /// its description, so the agent knows what is there without searching.
    pub(crate) async fn skill_briefing(&self, project: &str) -> Result<String, StoreError> {
        let skills = self.list_skills(Some(project)).await?;
        if skills.is_empty() {
            return Ok(String::new());
        }
        let mut out = String::from(
            "\n## Skills\n\nInstructions for repeatable tasks, installed under `.claude/skills`. \
             Use the matching skill instead of working it out again; `read_skill` shows one, \
             `save_skill` keeps a new one.\n\n",
        );
        let mut used = 0;
        let mut shown = 0;
        for skill in &skills {
            let line = format!(
                "- `{}` ({}): {}\n",
                skill.name,
                skill.project.as_deref().unwrap_or("global"),
                shorten(&skill.description, BRIEFING_DESCRIPTION_CHARS)
            );
            if used + line.len() > BRIEFING_SKILLS_CHARS {
                break;
            }
            out.push_str(&line);
            used += line.len();
            shown += 1;
        }
        if shown < skills.len() {
            let _ = write!(
                out,
                "\n{} more skills are not listed; use `skill_search`.\n",
                skills.len() - shown
            );
        }
        Ok(out)
    }

    /// Every version of a skill, the current one first. Works for removed skills too.
    pub async fn skill_versions(
        &self,
        name: &str,
        project: Option<&str>,
    ) -> Result<Vec<SkillVersion>, StoreError> {
        check_project(project)?;
        let rows: Vec<VersionRow> = sqlx::query_as(
            "select v.* from skills s cross join lateral (
                 select s.version, s.description, s.hash, s.files, s.author,
                        s.updated_at as changed_at, s.removed_at is null as current
                 union all
                 select o.version, o.description, o.hash, o.files, o.author, o.changed_at, false
                 from skill_versions o where o.skill_id = s.id
             ) v
             where s.tenant_id = $3 and s.name = $1 and s.project is not distinct from $2
             order by v.version desc",
        )
        .bind(name)
        .bind(project)
        .bind(self.tenant()?)
        .fetch_all(&self.pool)
        .await?;
        if rows.is_empty() {
            return Err(StoreError::NotFound(format!(
                "skill `{name}` ({})",
                scope(project)
            )));
        }
        Ok(rows
            .into_iter()
            .map(|row| SkillVersion {
                version: row.version,
                description: row.description,
                hash: row.hash,
                files: row.files.0.len(),
                author: row.author,
                changed_at: row.changed_at,
                current: row.current,
            })
            .collect())
    }

    /// One version of a skill with its files.
    pub async fn read_skill_version(
        &self,
        name: &str,
        project: Option<&str>,
        version: i32,
    ) -> Result<Skill, StoreError> {
        check_project(project)?;
        let row: Option<SkillRow> = sqlx::query_as(
            "select s.project, s.name, v.description, v.version, v.hash, v.files, v.author,
                    v.changed_at as updated_at
             from skills s cross join lateral (
                 select s.version, s.description, s.hash, s.files, s.author,
                        s.updated_at as changed_at
                 union all
                 select o.version, o.description, o.hash, o.files, o.author, o.changed_at
                 from skill_versions o where o.skill_id = s.id
             ) v
             where s.tenant_id = $4 and s.name = $1 and s.project is not distinct from $2
               and v.version = $3",
        )
        .bind(name)
        .bind(project)
        .bind(version)
        .bind(self.tenant()?)
        .fetch_optional(&self.pool)
        .await?;
        row.map(Skill::from).ok_or_else(|| {
            StoreError::NotFound(format!(
                "version {version} of skill `{name}` ({})",
                scope(project)
            ))
        })
    }

    /// Saves the files of an older version as the newest version.
    pub async fn restore_skill(
        &self,
        author: &str,
        name: &str,
        project: Option<&str>,
        version: i32,
    ) -> Result<(Skill, bool), StoreError> {
        let old = self.read_skill_version(name, project, version).await?;
        let current = self
            .skill_versions(name, project)
            .await?
            .first()
            .map(|v| v.version);
        self.save_skill(
            author,
            SaveSkill {
                project: project.map(Into::into),
                name: name.to_owned(),
                files: old.files,
                base_version: current,
            },
        )
        .await
    }

    /// Takes a skill out of distribution. Its versions stay; saving it again brings it back.
    pub async fn remove_skill(&self, name: &str, project: Option<&str>) -> Result<(), StoreError> {
        check_project(project)?;
        let removed = sqlx::query(
            "update skills set removed_at = now()
             where tenant_id = $3 and name = $1 and project is not distinct from $2
               and removed_at is null",
        )
        .bind(name)
        .bind(project)
        .bind(self.tenant()?)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if removed == 0 {
            return Err(StoreError::NotFound(format!(
                "skill `{name}` ({})",
                scope(project)
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
