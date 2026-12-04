use agent_memory_core::skills::{SKILL_FILE, SaveSkill, SkillFile};
use agent_memory_core::tasks::{CreateTaskList, FinishTask, NewTask, TaskStatus};
use agent_memory_core::{
    EntryFilter, Kind, RelationKind, RelationRequest, RememberRequest, SessionEvent,
};
use chrono::{TimeDelta, Utc};
use sqlx::PgPool;

use crate::embed::Embedder;
use crate::store::INITIAL_TENANT;
use crate::store::Store;

fn remember(path: &str, kind: Kind, valid_days: Option<i64>) -> RememberRequest {
    RememberRequest {
        path: path.into(),
        kind,
        summary: format!("About {path}"),
        overview: None,
        body: None,
        tags: vec![],
        valid_until: valid_days.map(|days| Utc::now() + TimeDelta::days(days)),
        extra: None,
        code_refs: vec![],
        relations: vec![],
    }
}

fn skill(project: Option<&str>, name: &str) -> SaveSkill {
    SaveSkill {
        project: project.map(Into::into),
        name: name.into(),
        files: vec![SkillFile::text(
            SKILL_FILE,
            format!("---\nname: {name}\ndescription: Does {name}\n---\n\n# {name}\n"),
        )],
        base_version: None,
    }
}

fn session(id: &str, project: &str, kind: &str) -> SessionEvent {
    serde_json::from_value(serde_json::json!({
        "session_id": id, "project": project, "agent": "claude", "event": kind
    }))
    .unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn cockpit_gathers_the_whole_project(pool: PgPool) {
    let store = Store::new(pool, Embedder::hashing()).in_tenant(INITIAL_TENANT);
    let task = |reference: &str| NewTask {
        reference: Some(reference.into()),
        title: format!("Task {reference}"),
        ..Default::default()
    };
    store
        .create_task_list(
            "claude",
            CreateTaskList {
                project: "app".into(),
                name: "work".into(),
                title: "Work".into(),
                tasks: vec![task("A-1"), task("A-2"), task("A-3"), task("A-4")],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    // A closed list does not count towards the tasks figure, just as it is not in the bar.
    store
        .create_task_list(
            "claude",
            CreateTaskList {
                project: "app".into(),
                name: "old".into(),
                title: "Old".into(),
                tasks: vec![task("O-1"), task("O-2")],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    store.close_task_list("claude", "app", "old").await.unwrap();
    let finish = |status, note: &str| FinishTask {
        status,
        note: note.into(),
        result: String::new(),
        evidence: Vec::new(),
    };
    for (reference, status, note) in [
        ("A-1", TaskStatus::Done, ""),
        ("A-2", TaskStatus::NeedsInput, "Which colour?"),
    ] {
        store
            .next_task("claude", "app", Some("work"), Some("s1"))
            .await
            .unwrap();
        store
            .finish_task(
                "claude",
                "app",
                "work",
                reference,
                Some("s1"),
                finish(status, note),
            )
            .await
            .unwrap();
    }
    store
        .next_task("werkbank", "app", Some("work"), Some("s2"))
        .await
        .unwrap();

    store
        .remember("claude", remember("app/decisions/db", Kind::Decision, None))
        .await
        .unwrap();
    store
        .remember("claude", remember("app/rules/tests", Kind::Rule, Some(3)))
        .await
        .unwrap();
    store
        .remember("claude", remember("app/facts/port", Kind::Fact, None))
        .await
        .unwrap();
    store
        .remember("claude", remember("other/facts/port", Kind::Fact, None))
        .await
        .unwrap();
    store
        .set_state("claude", "app", "# Stand: halbfertig\n\nmehr")
        .await
        .unwrap();
    let mut newer_port = remember("app/facts/port-v2", Kind::Fact, None);
    newer_port.relations = vec![RelationRequest {
        kind: RelationKind::Supersedes,
        path: "app/facts/port".into(),
    }];
    store.remember("claude", newer_port).await.unwrap();

    store
        .save_skill("claude", skill(Some("app"), "deploy"))
        .await
        .unwrap();
    store
        .save_skill("claude", skill(None, "review"))
        .await
        .unwrap();
    store
        .save_skill("claude", skill(Some("other"), "elsewhere"))
        .await
        .unwrap();

    store
        .record_session("test", &session("s1", "app", "start"))
        .await
        .unwrap();
    store
        .record_session("test", &session("s1", "app", "end"))
        .await
        .unwrap();
    store
        .record_session("test", &session("s2", "app", "start"))
        .await
        .unwrap();

    let cockpit = store.cockpit("app").await.unwrap();
    assert_eq!(cockpit.project, "app");
    assert!(cockpit.state.unwrap().body.starts_with("# Stand"));
    assert_eq!(cockpit.waiting.len(), 1);
    assert_eq!(cockpit.waiting[0].question, "Which colour?");
    assert!(cockpit.failed.is_empty());
    assert_eq!(cockpit.active.len(), 1);
    assert_eq!(cockpit.active[0].reference, "A-3");

    assert_eq!(cockpit.entries.total, 3);
    assert_eq!(cockpit.entries.by_kind.get("decision"), Some(&1));
    assert_eq!(cockpit.entries.by_kind.get("rule"), Some(&1));
    assert_eq!(cockpit.entries.by_kind.get("fact"), Some(&1));
    assert_eq!(cockpit.entries.expiring, 1);

    assert_eq!(cockpit.tasks.done, 1);
    assert_eq!(cockpit.tasks.total, 4);
    assert_eq!(cockpit.tasks.open_lists, 1);
    assert_eq!(cockpit.tasks.closed_lists, 1);
    assert_eq!(cockpit.task_lists.len(), 1);
    let next = cockpit.task_lists[0].next.as_ref().unwrap();
    assert_eq!(next.reference, "A-4");

    assert_eq!(cockpit.skills.project, 1);
    assert_eq!(cockpit.skills.global, 1);
    assert_eq!(cockpit.skills.latest.as_ref().unwrap().name, "review");

    assert_eq!(cockpit.sessions.total, 2);
    assert_eq!(cockpit.sessions.running, 1);
    assert_eq!(cockpit.sessions.uncondensed, 1);

    assert!(cockpit.graph.is_none());
    // Every entry but the working state, the replaced one included.
    assert_eq!(cockpit.recent.len(), 4);
    assert!(cockpit.recent.iter().all(|e| e.kind != Kind::State));

    // The overview, the cockpit and the entries page count the same entries.
    let overview = store.projects().await.unwrap();
    let app = overview.iter().find(|p| p.name == "app").unwrap();
    let current = store
        .browse_entries("app", None, EntryFilter::Current)
        .await
        .unwrap();
    assert_eq!(app.entries, cockpit.entries.total);
    assert_eq!(current.len() as i64, cockpit.entries.total);
    assert!(cockpit.recent.iter().all(|e| e.path.starts_with("app/")));
}

#[sqlx::test(migrations = "./migrations")]
async fn cockpit_of_an_empty_project_is_empty(pool: PgPool) {
    let store = Store::new(pool, Embedder::hashing()).in_tenant(INITIAL_TENANT);
    let cockpit = store.cockpit("nothing").await.unwrap();
    assert!(cockpit.state.is_none());
    assert_eq!(cockpit.entries.total, 0);
    assert_eq!(cockpit.tasks.total, 0);
    assert!(cockpit.task_lists.is_empty());
    assert!(cockpit.recent.is_empty());
    assert!(store.cockpit("../x").await.is_err());
}

#[sqlx::test(migrations = "./migrations")]
async fn the_next_task_respects_dependencies_like_the_briefing(pool: PgPool) {
    let store = Store::new(pool, Embedder::hashing()).in_tenant(INITIAL_TENANT);
    let task = |reference: &str| NewTask {
        reference: Some(reference.into()),
        title: format!("Task {reference}"),
        ..Default::default()
    };
    let mut waits = task("B");
    waits.depends_on = vec!["A".into()];
    store
        .create_task_list(
            "claude",
            CreateTaskList {
                project: "app".into(),
                name: "chain".into(),
                title: "Chain".into(),
                tasks: vec![task("A"), waits, task("C")],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    store
        .next_task("claude", "app", Some("chain"), Some("s1"))
        .await
        .unwrap();

    let cockpit = store.cockpit("app").await.unwrap();
    let next = cockpit.task_lists[0].next.as_ref().unwrap();
    assert_eq!(
        next.reference, "C",
        "B waits for A, which is still in progress"
    );
    let briefing = store.context("app").await.unwrap();
    assert!(briefing.contains("next: C"), "{briefing}");
}
