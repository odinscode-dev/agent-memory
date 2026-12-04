use agent_memory_core::tasks::{CreateTaskList, FinishTask, NewTask, TaskStatus, UpdateTaskList};
use sqlx::PgPool;

use super::*;
use crate::embed::Embedder;
use crate::store::INITIAL_TENANT;

fn store(pool: PgPool) -> Store {
    Store::new(pool, Embedder::hashing()).in_tenant(INITIAL_TENANT)
}

fn task(reference: &str, depends_on: &[&str]) -> NewTask {
    NewTask {
        reference: Some(reference.into()),
        title: format!("Do {reference}"),
        body: format!("Body of {reference}"),
        criteria: vec![format!("{reference} works"), "tests pass".into()],
        depends_on: depends_on.iter().map(|d| (*d).to_owned()).collect(),
    }
}

fn list(tasks: Vec<NewTask>) -> CreateTaskList {
    CreateTaskList {
        project: "app".into(),
        name: "tickets".into(),
        title: "Fifteen tickets".into(),
        description: "All tickets touch the login; keep the API stable.".into(),
        rules: "Commit after each ticket, never push.".into(),
        autopilot: None,
        tasks,
    }
}

fn done(evidence: &[&str]) -> FinishTask {
    FinishTask {
        status: TaskStatus::Done,
        note: String::new(),
        result: "Changed the login.\nMore details.".into(),
        evidence: evidence.iter().map(|e| (*e).to_owned()).collect(),
    }
}

fn parked(question: &str) -> FinishTask {
    FinishTask {
        status: TaskStatus::NeedsInput,
        note: question.into(),
        result: String::new(),
        evidence: vec![],
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn tasks_are_handed_out_in_order_with_the_description_once(pool: PgPool) {
    let store = store(pool);
    let created = store
        .create_task_list("claude", list(vec![task("A-1", &[]), task("A-2", &[])]))
        .await
        .unwrap();
    assert_eq!(created.summary.counts.open, 2);

    let first = store
        .next_task("claude", "app", None, Some("s1"))
        .await
        .unwrap();
    let taken = first.task.clone().unwrap();
    assert_eq!(taken.reference, "A-1");
    assert!(!first.resumed);
    assert!(first.description.as_deref().unwrap().contains("login"));
    let text = first.to_markdown();
    assert!(text.contains("## About this list") && text.contains("## Done when"));

    // Asking again hands out the same task with the description again: the agent may have lost
    // the first answer or compacted its context.
    let again = store
        .next_task("claude", "app", Some("tickets"), Some("s1"))
        .await
        .unwrap();
    assert!(again.resumed);
    assert_eq!(again.task.unwrap().reference, "A-1");
    assert!(again.rules.as_deref().unwrap().contains("never push"));

    // `done` needs evidence for every criterion.
    let missing = store
        .finish_task("claude", "app", "tickets", "A-1", Some("s1"), done(&["ok"]))
        .await;
    assert!(
        matches!(&missing, Err(StoreError::Invalid(m)) if m.contains("2. tests pass")),
        "{missing:?}"
    );
    let finished = store
        .finish_task(
            "claude",
            "app",
            "tickets",
            "A-1",
            Some("s1"),
            done(&["login works", "cargo test: 70 passed"]),
        )
        .await
        .unwrap();
    assert_eq!(finished.status, TaskStatus::Done);
    assert!(finished.finished_at.is_some());
    assert_eq!(finished.evidence.len(), 2);

    let next = store
        .next_task("claude", "app", None, Some("s1"))
        .await
        .unwrap();
    assert_eq!(next.task.unwrap().reference, "A-2");
    assert!(next.description.is_none(), "same session, same version");
}

#[sqlx::test(migrations = "./migrations")]
async fn dependencies_block_until_done_and_bad_ones_are_rejected(pool: PgPool) {
    let store = store(pool);
    assert!(matches!(
        store
            .create_task_list("claude", list(vec![task("A", &["B"]), task("B", &["A"])]))
            .await,
        Err(StoreError::Invalid(m)) if m.contains("cycle")
    ));
    assert!(matches!(
        store
            .create_task_list("claude", list(vec![task("A", &["Z"])]))
            .await,
        Err(StoreError::Invalid(m)) if m.contains("`Z`")
    ));
    assert!(matches!(
        store
            .create_task_list("claude", list(vec![task("A", &[]), task("A", &[])]))
            .await,
        Err(StoreError::Invalid(m)) if m.contains("twice")
    ));

    // The second task comes first in the list but waits for the third.
    let mut untitled = task("x", &[]);
    untitled.reference = None;
    store
        .create_task_list(
            "claude",
            list(vec![
                task("A", &[]),
                task("B", &["C"]),
                task("C", &[]),
                untitled,
            ]),
        )
        .await
        .unwrap();
    let detail = store.task_list("app", "tickets").await.unwrap();
    assert_eq!(detail.tasks[3].reference, "T4");
    assert_eq!(detail.tasks[1].depends_on, vec!["C"]);

    let mut order = Vec::new();
    for _ in 0..4 {
        let next = store
            .next_task("claude", "app", None, Some("s1"))
            .await
            .unwrap();
        let task = next.task.unwrap();
        order.push(task.reference.clone());
        store
            .finish_task(
                "claude",
                "app",
                "tickets",
                &task.reference,
                Some("s1"),
                done(&["a", "b"]),
            )
            .await
            .unwrap();
    }
    assert_eq!(order, vec!["A", "C", "B", "T4"]);

    // Tasks added later may depend on existing ones.
    store
        .add_tasks("claude", "app", "tickets", vec![task("D", &["A"])])
        .await
        .unwrap();
    assert!(matches!(
        store
            .add_tasks("claude", "app", "tickets", vec![task("E", &["nope"])])
            .await,
        Err(StoreError::Invalid(_))
    ));
}

#[sqlx::test(migrations = "./migrations")]
async fn questions_are_parked_and_answers_reopen_the_task(pool: PgPool) {
    let store = store(pool);
    store
        .create_task_list(
            "claude",
            list(vec![task("A", &[]), task("B", &["A"]), task("C", &[])]),
        )
        .await
        .unwrap();
    store
        .next_task("claude", "app", None, Some("s1"))
        .await
        .unwrap();
    assert!(
        store
            .finish_task("claude", "app", "tickets", "A", Some("s1"), parked("   "))
            .await
            .is_err()
    );
    store
        .finish_task(
            "claude",
            "app",
            "tickets",
            "A",
            Some("s1"),
            parked("Keep the old endpoint?"),
        )
        .await
        .unwrap();

    // B waits for A, so C comes next.
    let next = store
        .next_task("claude", "app", None, Some("s1"))
        .await
        .unwrap();
    assert_eq!(next.task.unwrap().reference, "C");
    store
        .finish_task(
            "claude",
            "app",
            "tickets",
            "C",
            Some("s1"),
            done(&["a", "b"]),
        )
        .await
        .unwrap();

    let nothing = store
        .next_task("claude", "app", None, Some("s1"))
        .await
        .unwrap();
    assert!(nothing.task.is_none());
    assert_eq!(nothing.waiting[0].reference, "A");
    assert_eq!(nothing.blocked[0].reference, "B");
    let text = nothing.to_markdown();
    assert!(text.contains("Keep the old endpoint?"), "{text}");

    store
        .answer_task("odin", "app", "tickets", "A", "Yes, keep it.")
        .await
        .unwrap();
    let next = store
        .next_task("claude", "app", None, Some("s1"))
        .await
        .unwrap();
    let task = next.task.clone().unwrap();
    assert_eq!(task.reference, "A");
    assert_eq!(task.answer, "Yes, keep it.");
    assert!(next.to_markdown().contains("Answer: Yes, keep it."));
    assert!(
        store
            .answer_task("odin", "app", "tickets", "C", "too late")
            .await
            .is_err()
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn held_tasks_belong_to_their_session_until_the_lease_runs_out(pool: PgPool) {
    let store = store(pool.clone());
    store
        .create_task_list("claude", list(vec![task("A", &[]), task("B", &[])]))
        .await
        .unwrap();
    store
        .next_task("claude", "app", None, Some("s1"))
        .await
        .unwrap();
    assert!(matches!(
        store
            .finish_task("claude", "app", "tickets", "A", Some("s2"), done(&["a", "b"]))
            .await,
        Err(StoreError::Invalid(m)) if m.contains("held by `s1`")
    ));
    let other = store
        .next_task("claude", "app", None, Some("s2"))
        .await
        .unwrap();
    assert_eq!(other.task.unwrap().reference, "B");

    sqlx::query("update tasks set lease_until = now() - interval '1 minute' where ref = 'A'")
        .execute(&pool)
        .await
        .unwrap();
    store
        .finish_task(
            "claude",
            "app",
            "tickets",
            "B",
            Some("s2"),
            done(&["a", "b"]),
        )
        .await
        .unwrap();
    let taken_over = store
        .next_task("claude", "app", None, Some("s2"))
        .await
        .unwrap();
    assert_eq!(taken_over.task.unwrap().reference, "A");
}

#[sqlx::test(migrations = "./migrations")]
async fn stop_check_keeps_the_session_working(pool: PgPool) {
    let store = store(pool.clone());
    store
        .create_task_list("claude", list(vec![task("A", &[]), task("B", &[])]))
        .await
        .unwrap();
    // A session that never touched the list may stop.
    assert_eq!(store.stop_check("app", "s1").await.unwrap().reason, None);

    store
        .next_task("claude", "app", None, Some("s1"))
        .await
        .unwrap();
    let check = store.stop_check("app", "s1").await.unwrap();
    assert!(check.reason.unwrap().contains("`A`"));

    store
        .finish_task(
            "claude",
            "app",
            "tickets",
            "A",
            Some("s1"),
            done(&["a", "b"]),
        )
        .await
        .unwrap();
    let after = store.stop_check("app", "s1").await.unwrap();
    assert!(after.reason.unwrap().contains("1 more task(s) ready"));
    assert!(after.progress > check.progress);
    assert_eq!(store.stop_check("app", "s2").await.unwrap().reason, None);

    // What others write in the list is no progress of this session.
    store
        .note_task("odin", "app", "tickets", None, "Looked at it.")
        .await
        .unwrap();
    assert_eq!(
        store.stop_check("app", "s1").await.unwrap().progress,
        after.progress
    );

    store
        .next_task("claude", "app", None, Some("s1"))
        .await
        .unwrap();
    store
        .finish_task(
            "claude",
            "app",
            "tickets",
            "B",
            Some("s1"),
            parked("Which colour?"),
        )
        .await
        .unwrap();
    // Only a question is left: the session may stop and ask it.
    assert_eq!(store.stop_check("app", "s1").await.unwrap().reason, None);

    // Without autopilot nobody is held back.
    store
        .answer_task("odin", "app", "tickets", "B", "Blue")
        .await
        .unwrap();
    assert!(
        store
            .stop_check("app", "s1")
            .await
            .unwrap()
            .reason
            .is_some()
    );
    sqlx::query("update task_lists set autopilot = false")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(store.stop_check("app", "s1").await.unwrap().reason, None);
}

#[sqlx::test(migrations = "./migrations")]
async fn closing_writes_a_report_and_ends_the_list(pool: PgPool) {
    let store = store(pool.clone());
    store
        .create_task_list("claude", list(vec![task("A", &[]), task("B", &[])]))
        .await
        .unwrap();
    assert!(
        store
            .context("app")
            .await
            .unwrap()
            .contains("- `tickets` Fifteen tickets: 0 of 2 done; next: A Do A")
    );
    store
        .next_task("claude", "app", None, Some("s1"))
        .await
        .unwrap();
    sqlx::query("update tasks set active_at = now() - interval '12 minutes' where ref = 'A'")
        .execute(&pool)
        .await
        .unwrap();
    let finished = store
        .finish_task(
            "claude",
            "app",
            "tickets",
            "A",
            Some("s1"),
            done(&["a", "b"]),
        )
        .await
        .unwrap();
    assert_eq!((finished.worked_seconds + 30) / 60, 12);

    let report = store
        .close_task_list("claude", "app", "tickets")
        .await
        .unwrap();
    assert!(report.contains("1 of 2 done"), "{report}");
    assert!(report.contains("## A Do A (done)"));
    assert!(report.contains("Active about 12 min."), "{report}");
    assert!(report.contains("## B Do B (open)"));
    assert_eq!(
        store
            .close_task_list("claude", "app", "tickets")
            .await
            .unwrap(),
        report
    );
    assert!(matches!(
        store.next_task("claude", "app", Some("tickets"), Some("s1")).await,
        Err(StoreError::Invalid(m)) if m.contains("closed")
    ));
    assert!(store.task_lists("app", false).await.unwrap().is_empty());
    assert_eq!(store.task_lists("app", true).await.unwrap().len(), 1);
    assert!(!store.context("app").await.unwrap().contains("Task lists"));
}

#[sqlx::test(migrations = "./migrations")]
async fn lists_are_found_by_name_or_by_the_session(pool: PgPool) {
    let store = store(pool);
    assert!(matches!(
        store.next_task("claude", "app", None, Some("s1")).await,
        Err(StoreError::NotFound(_))
    ));
    store
        .create_task_list("claude", list(vec![task("A", &[])]))
        .await
        .unwrap();
    let mut second = list(vec![task("X", &[])]);
    second.name = "other".into();
    store.create_task_list("claude", second).await.unwrap();
    assert!(matches!(
        store.next_task("claude", "app", None, Some("s1")).await,
        Err(StoreError::Invalid(m)) if m.contains("several")
    ));
    store
        .next_task("claude", "app", Some("other"), Some("s1"))
        .await
        .unwrap();
    // The session works on `other`, so that list is meant.
    let resumed = store
        .next_task("claude", "app", None, Some("s1"))
        .await
        .unwrap();
    assert_eq!(resumed.list.name, "other");
    assert!(
        store
            .create_task_list("claude", list(vec![task("A", &[])]))
            .await
            .is_err(),
        "names are unique per project"
    );
}

#[test]
fn cycles_are_found() {
    let graph: HashMap<&str, Vec<&str>> =
        HashMap::from([("a", vec!["b"]), ("b", vec!["c"]), ("c", vec![])]);
    assert_eq!(find_cycle(&graph), None);
    let graph: HashMap<&str, Vec<&str>> =
        HashMap::from([("a", vec!["b"]), ("b", vec!["c"]), ("c", vec!["a"])]);
    assert!(find_cycle(&graph).is_some());
}

#[sqlx::test(migrations = "./migrations")]
async fn changed_rules_reach_a_session_that_has_seen_the_list(pool: PgPool) {
    let store = store(pool);
    store
        .create_task_list("claude", list(vec![task("A-1", &[]), task("A-2", &[])]))
        .await
        .unwrap();
    let first = store
        .next_task("claude", "app", None, Some("s1"))
        .await
        .unwrap();
    assert!(first.rules.as_deref().unwrap().contains("never push"));

    // A new title alone does not repeat the description.
    store
        .update_task_list(
            "odin",
            "app",
            "tickets",
            UpdateTaskList {
                title: Some("Renamed".into()),
                ..UpdateTaskList::default()
            },
        )
        .await
        .unwrap();
    store
        .finish_task(
            "claude",
            "app",
            "tickets",
            "A-1",
            Some("s1"),
            done(&["login works", "tests pass"]),
        )
        .await
        .unwrap();
    let second = store
        .next_task("claude", "app", None, Some("s1"))
        .await
        .unwrap();
    assert_eq!(second.task.as_ref().unwrap().reference, "A-2");
    assert!(second.rules.is_none());

    store
        .update_task_list(
            "odin",
            "app",
            "tickets",
            UpdateTaskList {
                rules: Some("Never commit.".into()),
                ..UpdateTaskList::default()
            },
        )
        .await
        .unwrap();
    store
        .finish_task(
            "claude",
            "app",
            "tickets",
            "A-2",
            Some("s1"),
            done(&["login works", "tests pass"]),
        )
        .await
        .unwrap();
    store
        .add_tasks("claude", "app", "tickets", vec![task("A-3", &[])])
        .await
        .unwrap();
    let third = store
        .next_task("claude", "app", None, Some("s1"))
        .await
        .unwrap();
    assert_eq!(third.task.as_ref().unwrap().reference, "A-3");
    assert_eq!(third.rules.as_deref(), Some("Never commit."));
}

#[sqlx::test(migrations = "./migrations")]
async fn only_active_time_counts_and_survives_a_takeover(pool: PgPool) {
    let store = store(pool.clone());
    store
        .create_task_list("claude", list(vec![task("A", &[])]))
        .await
        .unwrap();
    let back = |minutes: i64| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "update tasks set active_at = now() - make_interval(mins => $1) where ref = 'A'",
            )
            .bind(i32::try_from(minutes).unwrap())
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    let worked = |pool: PgPool| async move {
        sqlx::query_scalar::<_, i64>("select worked_seconds from tasks where ref = 'A'")
            .fetch_one(&pool)
            .await
            .unwrap()
    };

    store
        .next_task("claude", "app", None, Some("s1"))
        .await
        .unwrap();
    // Ten minutes of work, then a note: counts.
    back(10).await;
    store
        .note_task("claude", "app", "tickets", Some("A"), "halfway")
        .await
        .unwrap();
    assert_eq!(worked(pool.clone()).await / 60, 10);
    // A night away, then the session ends a turn: a pause, adds nothing.
    back(20 * 60).await;
    store.stop_check("app", "s1").await.unwrap();
    assert_eq!(worked(pool.clone()).await / 60, 10);

    // The lease runs out and another session takes over; the first session's time stays.
    sqlx::query("update tasks set lease_until = now() - interval '1 minute' where ref = 'A'")
        .execute(&pool)
        .await
        .unwrap();
    let taken = store
        .next_task("claude", "app", None, Some("s2"))
        .await
        .unwrap();
    assert_eq!(taken.task.unwrap().reference, "A");
    back(5).await;
    let finished = store
        .finish_task(
            "claude",
            "app",
            "tickets",
            "A",
            Some("s2"),
            done(&["a", "b"]),
        )
        .await
        .unwrap();
    assert_eq!(finished.worked_seconds / 60, 15);
}

#[sqlx::test(migrations = "./migrations")]
async fn closing_books_running_tasks_and_reports_what_is_stored(pool: PgPool) {
    let store = store(pool.clone());
    store
        .create_task_list("claude", list(vec![task("A", &[]), task("B", &[])]))
        .await
        .unwrap();
    for session in ["s1", "s2"] {
        store
            .next_task("claude", "app", Some("tickets"), Some(session))
            .await
            .unwrap();
    }
    sqlx::query("update tasks set active_at = now() - interval '5 minutes'")
        .execute(&pool)
        .await
        .unwrap();

    let report = store
        .close_task_list("claude", "app", "tickets")
        .await
        .unwrap();
    assert!(report.contains("## A Do A (open)"), "{report}");
    assert!(!report.contains("in progress"), "{report}");
    assert!(report.contains("Active about 5 min."), "{report}");
    let detail = store.task_list("app", "tickets").await.unwrap();
    assert!(detail.tasks.iter().all(|t| t.status == TaskStatus::Open
        && t.claimed_by.is_none()
        && (t.worked_seconds + 30) / 60 == 5));
    assert_eq!(detail.report.as_deref(), Some(report.as_str()));
    assert_eq!(
        store
            .close_task_list("claude", "app", "tickets")
            .await
            .unwrap(),
        report
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn messages_and_list_choice_lead_the_agent_on(pool: PgPool) {
    let store = store(pool);
    // Generated refs step around the ones given.
    let untitled = |title: &str| NewTask {
        reference: None,
        ..task(title, &[])
    };
    let created = store
        .create_task_list(
            "claude",
            CreateTaskList {
                name: "first".into(),
                ..list(vec![untitled("one"), task("T1", &[]), untitled("two")])
            },
        )
        .await
        .unwrap();
    let refs: Vec<&str> = created.tasks.iter().map(|t| t.reference.as_str()).collect();
    assert_eq!(refs, ["T2", "T1", "T3"]);

    // An empty list name counts as none.
    let first = store
        .next_task("claude", "app", Some(""), Some("s1"))
        .await
        .unwrap();
    let taken = first.task.unwrap().reference;
    store
        .finish_task(
            "claude",
            "app",
            "first",
            &taken,
            Some("s1"),
            done(&["a", "b"]),
        )
        .await
        .unwrap();
    let again = store
        .finish_task(
            "claude",
            "app",
            "first",
            &taken,
            Some("s1"),
            done(&["a", "b"]),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&again, StoreError::Invalid(m) if m.contains("already done")),
        "{again:?}"
    );
    for _ in 0..2 {
        let next = store
            .next_task("claude", "app", None, Some("s1"))
            .await
            .unwrap();
        let reference = next.task.unwrap().reference;
        store
            .finish_task(
                "claude",
                "app",
                "first",
                &reference,
                Some("s1"),
                done(&["a", "b"]),
            )
            .await
            .unwrap();
    }

    // With the first list through, the session moves on to the list that has work.
    store
        .create_task_list(
            "claude",
            CreateTaskList {
                name: "second".into(),
                ..list(vec![task("S1", &[])])
            },
        )
        .await
        .unwrap();
    let next = store
        .next_task("claude", "app", None, Some("s1"))
        .await
        .unwrap();
    assert_eq!(next.task.unwrap().reference, "S1");

    store
        .close_task_list("claude", "app", "first")
        .await
        .unwrap();
    let reused = store
        .create_task_list(
            "claude",
            CreateTaskList {
                name: "first".into(),
                ..list(vec![task("X", &[])])
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&reused, StoreError::Invalid(m) if m.contains("closed")),
        "{reused:?}"
    );
}
