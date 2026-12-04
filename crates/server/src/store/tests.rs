use agent_memory_core::{
    Kind, RelationChange, RelationKind, RelationRequest, RememberRequest, SearchHit, SearchRequest,
    SessionEvent, SessionEventKind,
};
use sqlx::PgPool;

use agent_memory_core::Role;

use super::*;

fn store(pool: PgPool) -> Store {
    Store::new(pool, Embedder::hashing()).in_tenant(INITIAL_TENANT)
}

fn request(path: &str, kind: Kind, summary: &str, body: &str) -> RememberRequest {
    RememberRequest {
        path: path.into(),
        kind,
        summary: summary.into(),
        overview: None,
        body: Some(body.into()),
        tags: vec![],
        valid_until: None,
        extra: None,
        code_refs: vec![],
        relations: vec![],
    }
}

fn search(query: &str, project: Option<&str>) -> SearchRequest {
    SearchRequest {
        query: query.into(),
        project: project.map(Into::into),
        kind: None,
        limit: None,
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn remember_then_read_returns_the_entry(pool: PgPool) {
    let store = store(pool);
    let mut req = request(
        "app/decisions/db",
        Kind::Decision,
        "  Use\nPostgres ",
        "Because pgvector.",
    );
    req.tags = vec!["Storage".into(), "storage".into(), " ".into()];
    let saved = store.remember("claude", req).await.unwrap();

    assert_eq!(saved.project, "app");
    assert_eq!(saved.summary, "Use Postgres");
    assert_eq!(saved.tags, vec!["storage"]);
    assert_eq!(saved.version, 1);
    assert_eq!(store.read("app/decisions/db").await.unwrap(), Some(saved));
    assert_eq!(store.read("app/decisions/missing").await.unwrap(), None);
}

#[sqlx::test(migrations = "./migrations")]
async fn remember_again_keeps_the_previous_version(pool: PgPool) {
    let store = store(pool.clone());
    store
        .remember(
            "claude",
            request("app/facts/port", Kind::Fact, "Port 7600", "first"),
        )
        .await
        .unwrap();
    let updated = store
        .remember(
            "claude-desktop",
            request("app/facts/port", Kind::Fact, "Port 7601", "second"),
        )
        .await
        .unwrap();

    assert_eq!(updated.version, 2);
    assert_eq!(updated.author, "claude-desktop");
    let history: Vec<(i32, String, String)> =
        sqlx::query_as("select version, summary, author from entry_versions order by version")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(history, vec![(1, "Port 7600".into(), "claude".into())]);
}

#[sqlx::test(migrations = "./migrations")]
async fn remember_rejects_bad_input(pool: PgPool) {
    let store = store(pool);
    for req in [
        request("App/x", Kind::Note, "x", ""),
        request("app", Kind::Note, "x", ""),
        request("app/x", Kind::Note, "   ", ""),
        request("app/state", Kind::Note, "x", ""),
        request("app/notes/state", Kind::State, "x", ""),
    ] {
        assert!(
            store.remember("claude", req.clone()).await.is_err(),
            "{req:?}"
        );
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn search_finds_by_meaning_and_keyword_and_respects_filters(pool: PgPool) {
    let store = store(pool);
    store
        .remember(
            "claude",
            request(
                "app/decisions/db",
                Kind::Decision,
                "Datenbank ist Postgres",
                "Wir speichern Vektoren mit pgvector in Postgres.",
            ),
        )
        .await
        .unwrap();
    store
        .remember(
            "claude",
            request(
                "app/notes/lunch",
                Kind::Note,
                "Mittagessen",
                "Freitags gibt es Pizza.",
            ),
        )
        .await
        .unwrap();
    store
        .remember(
            "claude",
            request(
                "other/decisions/db",
                Kind::Decision,
                "Datenbank ist SQLite",
                "Eine Datei.",
            ),
        )
        .await
        .unwrap();

    let hits = store
        .search(&search("Postgres Datenbank", Some("app")))
        .await
        .unwrap();
    assert_eq!(hits[0].path, "app/decisions/db");
    assert!(hits.iter().all(|h| h.path.starts_with("app/")));

    let mut only_notes = search("Pizza", None);
    only_notes.kind = Some(Kind::Note);
    let hits = store.search(&only_notes).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].path, "app/notes/lunch");

    assert!(store.search(&search("  ", None)).await.is_err());
}

#[sqlx::test(migrations = "./migrations")]
async fn forgotten_entries_leave_search_but_stay_readable(pool: PgPool) {
    let store = store(pool);
    store
        .remember(
            "claude",
            request("app/notes/old", Kind::Note, "Alter Plan", "Redis nutzen."),
        )
        .await
        .unwrap();
    let forgotten = store.forget("odin", "app/notes/old").await.unwrap();

    assert_eq!(forgotten.version, 2);
    assert!(forgotten.valid_until.is_some());
    assert!(
        store
            .search(&search("Redis Plan", Some("app")))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(store.read("app/notes/old").await.unwrap().is_some());
    assert!(matches!(
        store.forget("odin", "app/notes/missing").await,
        Err(StoreError::NotFound(_))
    ));
}

#[sqlx::test(migrations = "./migrations")]
async fn superseded_entries_leave_search_and_context_and_relations_show_both_ways(pool: PgPool) {
    let store = store(pool);
    store
        .remember(
            "claude",
            request(
                "app/decisions/db",
                Kind::Decision,
                "Use MySQL",
                "Old choice.",
            ),
        )
        .await
        .unwrap();
    store
        .remember(
            "claude",
            request(
                "app/notes/load",
                Kind::Note,
                "Load test numbers",
                "Many rows.",
            ),
        )
        .await
        .unwrap();
    let mut newer = request(
        "app/decisions/db-postgres",
        Kind::Decision,
        "Use Postgres instead of MySQL",
        "pgvector decides it.",
    );
    newer.relations = vec![
        RelationRequest {
            kind: RelationKind::Supersedes,
            path: "app/decisions/db".into(),
        },
        RelationRequest {
            kind: RelationKind::RelatesTo,
            path: "app/notes/load".into(),
        },
    ];
    let saved = store.remember("claude", newer.clone()).await.unwrap();
    assert_eq!(saved.relations.len(), 2);
    assert!(saved.relations.iter().all(|r| r.outgoing));

    // Saving again with the same relations adds nothing twice.
    let saved = store.remember("claude", newer).await.unwrap();
    assert_eq!(saved.relations.len(), 2);

    let old = store.read("app/decisions/db").await.unwrap().unwrap();
    assert_eq!(old.relations.len(), 1);
    assert!(!old.relations[0].outgoing);
    assert_eq!(old.relations[0].path, "app/decisions/db-postgres");
    assert!(
        old.to_markdown()
            .contains("superseded by `app/decisions/db-postgres`")
    );

    let hits = store.search(&search("MySQL", Some("app"))).await.unwrap();
    assert!(
        hits.iter().all(|h| h.path != "app/decisions/db"),
        "{hits:?}"
    );
    let briefing = store.context("app").await.unwrap();
    assert!(!briefing.contains("Use MySQL"));
    assert!(briefing.contains("Use Postgres instead of MySQL"));
}

#[sqlx::test(migrations = "./migrations")]
async fn relations_need_an_existing_other_entry(pool: PgPool) {
    let store = store(pool);
    let mut req = request("app/facts/a", Kind::Fact, "A", "");
    req.relations = vec![RelationRequest {
        kind: RelationKind::Extends,
        path: "app/facts/missing".into(),
    }];
    assert!(matches!(
        store.remember("claude", req.clone()).await,
        Err(StoreError::Invalid(_))
    ));
    // Nothing was saved.
    assert_eq!(store.read("app/facts/a").await.unwrap(), None);

    req.relations[0].path = "app/facts/a".into();
    assert!(matches!(
        store.remember("claude", req).await,
        Err(StoreError::Invalid(_))
    ));
}

#[sqlx::test(migrations = "./migrations")]
async fn state_is_set_read_and_expires(pool: PgPool) {
    let store = store(pool.clone());
    assert!(store.state("app").await.unwrap().is_none());

    let state = store
        .set_state(
            "claude",
            "app",
            "## Goal: finish search\n\nNext: write tests.",
        )
        .await
        .unwrap();
    assert_eq!(state.path, "app/state");
    assert_eq!(state.summary, "Goal: finish search");
    assert!(state.valid_until.unwrap() > Utc::now() + Duration::days(13));
    assert_eq!(store.state("app").await.unwrap(), Some(state));

    sqlx::query(
        "update entries set valid_until = now() - interval '1 minute' where path = 'app/state'",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(store.state("app").await.unwrap().is_none());
    assert!(store.set_state("claude", "app", " \n ").await.is_err());
}

#[sqlx::test(migrations = "./migrations")]
async fn context_lists_state_first_then_kinds_in_order(pool: PgPool) {
    let store = store(pool);
    let empty = store.context("app").await.unwrap();
    assert!(empty.contains("Nothing stored for this project yet"));

    store
        .remember("claude", request("app/notes/n", Kind::Note, "A note", ""))
        .await
        .unwrap();
    store
        .remember(
            "claude",
            request("app/decisions/d", Kind::Decision, "A decision", ""),
        )
        .await
        .unwrap();
    store
        .remember("claude", request("app/rules/r", Kind::Rule, "A rule", ""))
        .await
        .unwrap();
    store
        .remember(
            "claude",
            request("app/skills/s", Kind::Skill, "A skill", ""),
        )
        .await
        .unwrap();
    store
        .remember(
            "claude",
            request("other/rules/r", Kind::Rule, "Foreign rule", ""),
        )
        .await
        .unwrap();
    store
        .set_state("claude", "app", "Working on context")
        .await
        .unwrap();

    let text = store.context("app").await.unwrap();
    let position = |needle: &str| {
        text.find(needle)
            .unwrap_or_else(|| panic!("{needle} missing"))
    };
    assert!(position("## Working state") < position("## Rules"));
    assert!(position("- A rule (`app/rules/r`)") < position("- A decision"));
    assert!(position("- A decision") < position("- A note"));
    assert!(!text.contains("A skill"));
    assert!(!text.contains("Foreign rule"));
}

#[sqlx::test(migrations = "./migrations")]
async fn sessions_record_start_and_end(pool: PgPool) {
    let store = store(pool.clone());
    let mut event = SessionEvent {
        session_id: "s1".into(),
        project: "app".into(),
        agent: "claude".into(),
        event: SessionEventKind::Start,
        transcript_path: Some("/tmp/s1.jsonl".into()),
        transcript_bytes: None,
        reason: None,
    };
    store.record_session("test", &event).await.unwrap();
    event.event = SessionEventKind::End;
    event.transcript_path = None;
    event.reason = Some("exit".into());
    store.record_session("test", &event).await.unwrap();

    let row: (Option<String>, Option<String>, bool) =
        sqlx::query_as("select transcript_path, end_reason, ended_at is not null from sessions")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        row,
        (Some("/tmp/s1.jsonl".into()), Some("exit".into()), true)
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn clients_authenticate_with_their_token_only(pool: PgPool) {
    let store = store(pool);
    let token = store
        .create_client("laptop", "odin", Role::Admin)
        .await
        .unwrap();
    assert!(token.starts_with("am_"));
    assert!(
        store
            .create_client("laptop", "odin", Role::Admin)
            .await
            .is_err()
    );

    let caller = store.authenticate(&token).await.unwrap().unwrap();
    assert_eq!(caller.client, "laptop");
    assert_eq!(caller.tenant, INITIAL_TENANT);
    assert_eq!(caller.tenant_name, "odin");
    assert_eq!(caller.role, Role::Admin);
    assert_eq!(store.authenticate("am_wrong").await.unwrap(), None);
    assert!(
        store.list_clients().await.unwrap()[0]
            .last_used_at
            .is_some()
    );

    assert!(store.remove_client("laptop").await.unwrap());
    assert_eq!(store.authenticate(&token).await.unwrap(), None);
}

#[test]
fn split_keeps_short_text_in_one_chunk() {
    assert_eq!(
        split_for_index("Title", &[], None, "Body"),
        vec!["# Title\n\nBody".to_owned()]
    );
}

#[test]
fn split_cuts_long_text_into_bounded_chunks() {
    let body = (0..40)
        .map(|i| format!("## Section {i}\n\nSome words about section {i}."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let chunks = split_for_index("Title", &[], Some("Overview"), &body);
    assert!(chunks.len() > 1);
    assert!(chunks.iter().all(|c| c.chars().count() <= 1200));
}

fn session_event(id: &str, kind: SessionEventKind) -> SessionEvent {
    SessionEvent {
        session_id: id.into(),
        project: "app".into(),
        agent: "claude".into(),
        event: kind,
        transcript_path: Some(format!("/tmp/{id}.jsonl")),
        transcript_bytes: None,
        reason: None,
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn pending_sessions_and_condensing(pool: PgPool) {
    let store = store(pool.clone());
    store
        .record_session("test", &session_event("done", SessionEventKind::Start))
        .await
        .unwrap();
    store
        .record_session("test", &session_event("done", SessionEventKind::End))
        .await
        .unwrap();
    store
        .record_session("test", &session_event("running", SessionEventKind::Start))
        .await
        .unwrap();

    let pending = store.pending_sessions("app").await.unwrap();
    let ids: Vec<&str> = pending.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["done", "running"]);
    // Only the ended session counts for the hint; the running one may be the current session.
    let briefing = store.context("app").await.unwrap();
    assert!(briefing.contains("1 earlier session(s)"), "{briefing}");

    store
        .mark_condensed("test", "done", 1234, None)
        .await
        .unwrap();
    let pending = store.pending_sessions("app").await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, "running");
    assert!(
        !store
            .context("app")
            .await
            .unwrap()
            .contains("earlier session")
    );

    // A running session stays in the list after condensing: only the client sees how far its
    // transcript grew since. It is pending again for the hint once it ends.
    store
        .mark_condensed("test", "running", 50, None)
        .await
        .unwrap();
    assert_eq!(store.pending_sessions("app").await.unwrap().len(), 1);
    sqlx::query(
        "update sessions set condensed_at = now() - interval '1 minute' where id = 'running'",
    )
    .execute(&pool)
    .await
    .unwrap();
    store
        .record_session("test", &session_event("running", SessionEventKind::End))
        .await
        .unwrap();
    let pending = store.pending_sessions("app").await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].condensed_bytes, 50);

    assert!(matches!(
        store.mark_condensed("test", "missing", 1, None).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(
        store
            .mark_condensed("test", "done", -1, None)
            .await
            .is_err()
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn list_entries_shows_only_current_knowledge(pool: PgPool) {
    let store = store(pool);
    for (path, kind) in [
        ("app/decisions/db", Kind::Decision),
        ("app/rules/english", Kind::Rule),
        ("app/sessions/s1", Kind::Session),
        ("other/facts/x", Kind::Fact),
    ] {
        store
            .remember("claude", request(path, kind, path, ""))
            .await
            .unwrap();
    }
    store.forget("claude", "app/rules/english").await.unwrap();
    let list = store.list_entries("app").await.unwrap();
    let paths: Vec<&str> = list.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(paths, vec!["app/decisions/db"]);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_replaced_entry_returns_when_its_replacement_is_forgotten(pool: PgPool) {
    let store = store(pool);
    store
        .remember(
            "a",
            request(
                "app/decisions/old",
                Kind::Decision,
                "Widgets are stored in files",
                "Widgets live on disk.",
            ),
        )
        .await
        .unwrap();
    let mut newer = request(
        "app/decisions/new",
        Kind::Decision,
        "Widgets are stored in the database",
        "Widgets live in Postgres.",
    );
    newer.relations = vec![RelationRequest {
        kind: RelationKind::Supersedes,
        path: "app/decisions/old".into(),
    }];
    store.remember("a", newer).await.unwrap();

    let paths = |hits: Vec<SearchHit>| hits.into_iter().map(|h| h.path).collect::<Vec<_>>();
    let found = paths(store.search(&search("widgets", Some("app"))).await.unwrap());
    assert_eq!(found, ["app/decisions/new"]);
    let context = store.context("app").await.unwrap();
    assert!(!context.contains("app/decisions/old"), "{context}");

    store.forget("a", "app/decisions/new").await.unwrap();
    let found = paths(store.search(&search("widgets", Some("app"))).await.unwrap());
    assert_eq!(found, ["app/decisions/old"]);
    let context = store.context("app").await.unwrap();
    assert!(context.contains("app/decisions/old"), "{context}");
}

#[sqlx::test(migrations = "./migrations")]
async fn entries_cannot_replace_each_other(pool: PgPool) {
    let store = store(pool);
    for path in ["app/rules/a", "app/rules/b", "app/rules/c"] {
        store
            .remember("a", request(path, Kind::Rule, "A rule", "Body."))
            .await
            .unwrap();
    }
    let replaces = |from: &str, to: &str| RelationChange {
        from: from.into(),
        kind: RelationKind::Supersedes,
        to: to.into(),
    };
    store
        .relate(&replaces("app/rules/b", "app/rules/a"))
        .await
        .unwrap();
    store
        .relate(&replaces("app/rules/c", "app/rules/b"))
        .await
        .unwrap();

    let direct = store.relate(&replaces("app/rules/a", "app/rules/b")).await;
    assert!(matches!(direct, Err(StoreError::Invalid(_))), "{direct:?}");
    let indirect = store.relate(&replaces("app/rules/a", "app/rules/c")).await;
    assert!(
        matches!(indirect, Err(StoreError::Invalid(_))),
        "{indirect:?}"
    );

    let mut again = request("app/rules/a", Kind::Rule, "A rule, refined", "Body.");
    again.relations = vec![RelationRequest {
        kind: RelationKind::Supersedes,
        path: "app/rules/c".into(),
    }];
    let saved = store.remember("a", again).await;
    assert!(matches!(saved, Err(StoreError::Invalid(_))), "{saved:?}");
    let current = store.read("app/rules/a").await.unwrap().unwrap();
    assert_eq!(
        current.summary, "A rule",
        "the rejected version is not kept"
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn a_session_that_ends_while_condensing_stays_open(pool: PgPool) {
    let store = store(pool);
    let mut start = session_event("s1", SessionEventKind::Start);
    start.transcript_bytes = Some(5000);
    store.record_session("test", &start).await.unwrap();

    let mut end = session_event("s1", SessionEventKind::End);
    end.transcript_bytes = Some(17_944);
    store.record_session("test", &end).await.unwrap();
    // Condensing read the transcript before it ended and marks it afterwards.
    store
        .mark_condensed("test", "s1", 11_215, None)
        .await
        .unwrap();

    let pending = store.pending_sessions("app").await.unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].condensed_bytes, 11_215);
    let briefing = store.context("app").await.unwrap();
    assert!(briefing.contains("1 earlier session(s)"), "{briefing}");

    store
        .mark_condensed("test", "s1", 17_944, None)
        .await
        .unwrap();
    assert!(store.pending_sessions("app").await.unwrap().is_empty());
    let briefing = store.context("app").await.unwrap();
    assert!(!briefing.contains("earlier session"), "{briefing}");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_discarded_session_is_no_longer_open(pool: PgPool) {
    let store = store(pool);
    store
        .record_session("test", &session_event("gone", SessionEventKind::Start))
        .await
        .unwrap();
    store
        .record_session("test", &session_event("gone", SessionEventKind::End))
        .await
        .unwrap();
    assert_eq!(store.pending_sessions("app").await.unwrap().len(), 1);
    assert!(
        store
            .context("app")
            .await
            .unwrap()
            .contains("1 earlier session(s)")
    );

    store.discard_session("gone").await.unwrap();
    assert!(store.pending_sessions("app").await.unwrap().is_empty());
    assert!(
        !store
            .context("app")
            .await
            .unwrap()
            .contains("earlier session")
    );
    let history = store.session_history("app").await.unwrap();
    assert!(history[0].discarded_at.is_some());
    assert!(!history[0].needs_condensing);
    assert!(matches!(
        store.discard_session("missing").await,
        Err(StoreError::NotFound(_))
    ));
}

#[sqlx::test(migrations = "./migrations")]
async fn a_restored_session_is_open_again(pool: PgPool) {
    let store = store(pool);
    store
        .record_session("test", &session_event("back", SessionEventKind::Start))
        .await
        .unwrap();
    store
        .record_session("test", &session_event("back", SessionEventKind::End))
        .await
        .unwrap();
    store.discard_session("back").await.unwrap();
    assert!(store.pending_sessions("app").await.unwrap().is_empty());

    store.restore_session("back").await.unwrap();
    assert_eq!(store.pending_sessions("app").await.unwrap().len(), 1);
    let history = store.session_history("app").await.unwrap();
    assert!(history[0].discarded_at.is_none());
    assert!(history[0].needs_condensing);
    assert!(
        store
            .context("app")
            .await
            .unwrap()
            .contains("1 earlier session(s)")
    );
    // Restoring a session that was not discarded changes nothing.
    store.restore_session("back").await.unwrap();
    assert!(matches!(
        store.restore_session("missing").await,
        Err(StoreError::NotFound(_))
    ));

    let other = store.in_tenant(store.create_tenant("other").await.unwrap());
    store.discard_session("back").await.unwrap();
    assert!(matches!(
        other.restore_session("back").await,
        Err(StoreError::NotFound(_))
    ));
    assert!(
        store.session_history("app").await.unwrap()[0]
            .discarded_at
            .is_some()
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn text_with_nul_is_refused_with_a_reason(pool: PgPool) {
    let store = store(pool);
    let error = store
        .remember(
            "claude",
            request("app/facts/nul", Kind::Fact, "A\0B", "body"),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&error, StoreError::Invalid(m) if m.contains("NUL")),
        "{error:?}"
    );
    let error = store.search(&search("\0abc", None)).await.unwrap_err();
    assert!(matches!(error, StoreError::Invalid(_)), "{error:?}");
}

#[sqlx::test(migrations = "./migrations")]
async fn briefing_counts_every_entry_it_leaves_out(pool: PgPool) {
    let store = store(pool);
    for n in 0..130 {
        let path = format!("app/facts/fact-{n:03}");
        let summary = format!("Fact number {n} about something worth knowing in the project");
        store
            .remember("claude", request(&path, Kind::Fact, &summary, "body"))
            .await
            .unwrap();
    }
    let briefing = store.context("app").await.unwrap();
    let shown = briefing.matches("(`app/facts/").count();
    assert!(shown < 100, "{shown}");
    let expected = format!("{} more entries are not listed", 130 - shown);
    assert!(briefing.contains(&expected), "{briefing}");
}

#[sqlx::test(migrations = "./migrations")]
async fn tags_make_an_entry_findable(pool: PgPool) {
    let store = store(pool);
    let mut req = request("app/facts/port", Kind::Fact, "Port of the server", "7600");
    req.tags = vec!["netzwerk".into()];
    store.remember("claude", req).await.unwrap();
    let hits = store
        .search(&search("netzwerk", Some("app")))
        .await
        .unwrap();
    assert_eq!(
        hits.first().map(|h| h.path.as_str()),
        Some("app/facts/port")
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn one_run_at_a_time_condenses_a_session(pool: PgPool) {
    let store = store(pool.clone());
    let event: SessionEvent = serde_json::from_value(serde_json::json!({
        "session_id": "s-claim", "project": "app", "agent": "claude", "event": "start"
    }))
    .unwrap();
    store.record_session("claude", &event).await.unwrap();

    store.claim_session("s-claim", "run-a").await.unwrap();
    store.claim_session("s-claim", "run-a").await.unwrap();
    assert!(matches!(
        store.claim_session("s-claim", "run-b").await,
        Err(StoreError::Conflict(_))
    ));
    store.release_session("s-claim", "run-b").await.unwrap();
    assert!(store.claim_session("s-claim", "run-b").await.is_err());
    store.release_session("s-claim", "run-a").await.unwrap();
    store.claim_session("s-claim", "run-b").await.unwrap();

    // A run that stopped without giving the session back loses it after the lease.
    sqlx::query("update sessions set condensing_until = now() - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    store.claim_session("s-claim", "run-c").await.unwrap();
    assert!(matches!(
        store.claim_session("missing", "run-c").await,
        Err(StoreError::NotFound(_))
    ));
}

#[test]
fn callers_never_see_database_or_embedding_internals() {
    let database = StoreError::Database(sqlx::Error::PoolTimedOut);
    assert_eq!(database.public_message(), "internal error");
    let embed = StoreError::Embed(crate::embed::EmbedError::Dimensions { got: 3 });
    assert!(!embed.public_message().contains("dimensions"));
    let invalid = StoreError::Invalid("summary must not be empty".into());
    assert_eq!(invalid.public_message(), "summary must not be empty");
}

#[sqlx::test(migrations = "./migrations")]
async fn a_project_is_deleted_with_everything_stored_for_it(pool: PgPool) {
    let store = store(pool.clone());
    for path in ["gone/facts/a", "gone/notes/b", "kept/facts/c"] {
        store
            .remember("claude", request(path, Kind::Fact, "Something", "body"))
            .await
            .unwrap();
    }
    store
        .relate(&RelationChange {
            from: "kept/facts/c".into(),
            to: "gone/facts/a".into(),
            kind: RelationKind::RelatesTo,
        })
        .await
        .unwrap();
    let event: SessionEvent = serde_json::from_value(serde_json::json!({
        "session_id": "s-gone", "project": "gone", "agent": "claude", "event": "start"
    }))
    .unwrap();
    store.record_session("claude", &event).await.unwrap();

    assert!(matches!(
        store.delete_project("gone", "kept").await,
        Err(StoreError::Invalid(_))
    ));
    let deleted = store.delete_project("gone", "gone").await.unwrap();
    assert_eq!((deleted.entries, deleted.sessions), (2, 1));
    assert_eq!(store.read("gone/facts/a").await.unwrap(), None);
    assert!(store.read("kept/facts/c").await.unwrap().is_some());
    let left: i64 = sqlx::query_scalar("select count(*) from relations")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    assert!(matches!(
        store.delete_project("gone", "gone").await,
        Err(StoreError::NotFound(_))
    ));
}

#[sqlx::test(migrations = "./migrations")]
async fn tenants_keep_the_same_paths_and_projects_apart(pool: PgPool) {
    let odin = store(pool);
    let other = odin.in_tenant(odin.create_tenant("other").await.unwrap());
    odin.remember(
        "odin",
        request("shared/facts/db", Kind::Fact, "Odin uses Postgres", "pg"),
    )
    .await
    .unwrap();
    other
        .remember(
            "guest",
            request("shared/facts/db", Kind::Fact, "Guest uses SQLite", "lite"),
        )
        .await
        .unwrap();
    other
        .set_state("guest", "shared", "# Guest state")
        .await
        .unwrap();

    let mine = odin.read("shared/facts/db").await.unwrap().unwrap();
    let theirs = other.read("shared/facts/db").await.unwrap().unwrap();
    assert_eq!(mine.summary, "Odin uses Postgres");
    assert_eq!(theirs.summary, "Guest uses SQLite");
    assert_ne!(mine.id, theirs.id);
    assert!(odin.state("shared").await.unwrap().is_none());
    assert_eq!(odin.list_entries("shared").await.unwrap().len(), 1);
    assert_eq!(odin.projects().await.unwrap().len(), 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn a_store_without_tenant_refuses_tenant_data(pool: PgPool) {
    let loose = Store::new(pool, Embedder::hashing());
    assert!(matches!(
        loose.read("shared/facts/db").await,
        Err(StoreError::NoTenant)
    ));
    assert!(matches!(
        loose.list_entries("shared").await,
        Err(StoreError::NoTenant)
    ));
}
