use std::sync::{Arc, Mutex};

use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};

use super::*;

type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// A YouTrack stand-in that records what it receives.
async fn youtrack() -> (YouTrack, Seen) {
    let seen: Seen = Arc::default();
    let record = |seen: &Seen, what: &str, body: Value| {
        seen.lock().unwrap().push((what.to_owned(), body));
    };
    let app = Router::new()
        .route(
            "/api/admin/projects",
            get(|| async { Json(json!([{"id": "0-1", "shortName": "OTHER"}, {"id": "0-10", "shortName": "MEM"}])) }),
        )
        .route(
            "/api/admin/timeTrackingSettings/workItemTypes",
            get(|| async { Json(json!([{"id": "184-0", "name": "Entwicklung"}, {"id": "184-1", "name": "Testen"}])) }),
        )
        .route(
            "/api/issues",
            post(move |State(seen): State<Seen>, Json(body): Json<Value>| async move {
                record(&seen, "create", body);
                Json(json!({"idReadable": "MEM-42"}))
            }),
        )
        .route(
            "/api/commands",
            post(move |State(seen): State<Seen>, Json(body): Json<Value>| async move {
                if body["query"] == "State Broken" {
                    return Err((StatusCode::BAD_REQUEST, Json(json!({"error": "bad_request", "error_description": "Unknown state"}))));
                }
                record(&seen, "command", body);
                Ok(Json(json!({})))
            }),
        )
        .route(
            "/api/issues/{id}/timeTracking/workItems",
            post(
                move |State(seen): State<Seen>, UrlPath(id): UrlPath<String>, Json(body): Json<Value>| async move {
                    record(&seen, &format!("book {id}"), body);
                    Json(json!({"id": "1"}))
                },
            )
            .get(|UrlPath(id): UrlPath<String>| async move {
                if id == "MEM-500" {
                    return Err(StatusCode::INTERNAL_SERVER_ERROR);
                }
                Ok(Json(json!([{"duration": {"minutes": 15}, "text": "Built it", "date": 0}])))
            }),
        )
        .route(
            "/api/issues/{id}",
            get(|UrlPath(id): UrlPath<String>| async move {
                Json(json!({"idReadable": id, "summary": "Summary of the ticket", "customFields": [
                    {"name": "Spent time", "value": {"presentation": "15m"}}
                ]}))
            }),
        )
        .with_state(seen.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let config = TicketConfig {
        url: Some(format!("http://{address}/")),
        token: Some("test-token".into()),
        projects: BTreeMap::new(),
    };
    (YouTrack::new(&config).unwrap(), seen)
}

#[tokio::test]
async fn creates_commands_and_books() {
    let (youtrack, seen) = youtrack().await;
    let id = youtrack.create("mem", "Title", "Body").await.unwrap();
    assert_eq!(id, "MEM-42");
    youtrack.command("MEM-42", "State Done").await.unwrap();
    let day = DateTime::parse_from_rfc3339("2026-12-03T14:30:00Z")
        .unwrap()
        .to_utc();
    youtrack
        .book("MEM-42", 15, day, "Built it", "entwicklung")
        .await
        .unwrap();
    let items = youtrack.work_items("MEM-42").await.unwrap();
    assert_eq!(items[0].duration.minutes, 15);

    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].0, "create");
    assert_eq!(seen[0].1["project"]["id"], "0-10");
    assert_eq!(seen[0].1["summary"], "Title");
    assert_eq!(seen[1].1["issues"][0]["idReadable"], "MEM-42");
    assert_eq!(seen[2].0, "book MEM-42");
    assert_eq!(seen[2].1["type"]["id"], "184-0");
    assert_eq!(seen[2].1["duration"]["minutes"], 15);
    assert_eq!(
        seen[2].1["date"], 1_796_256_000_000_i64,
        "midnight UTC of the day"
    );
}

#[tokio::test]
async fn errors_carry_the_youtrack_message() {
    let (youtrack, _) = youtrack().await;
    let error = youtrack
        .command("MEM-42", "State Broken")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Unknown state"), "{error}");
    let error = youtrack.create("NOPE", "T", "").await.unwrap_err();
    assert!(error.to_string().contains("no YouTrack project `NOPE`"));
    let day = Utc::now();
    let error = youtrack
        .book("MEM-42", 5, day, "x", "Kaffee")
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("known: Entwicklung, Testen"),
        "{error}"
    );
}

#[test]
fn ticket_ids_are_checked() {
    assert_eq!(check_ticket("mem-12").unwrap(), "MEM-12");
    assert!(check_ticket("MEM").is_err());
    assert!(check_ticket("MEM-1/../x").is_err());
    assert!(check_ticket("-12").is_err());
}

#[test]
fn issue_fields_are_read_by_name() {
    let issue: Issue = serde_json::from_value(json!({
        "idReadable": "MEM-1", "summary": "S",
        "customFields": [
            {"name": "State", "value": {"name": "Done"}},
            {"name": "Spent time", "value": {"presentation": "15m"}},
            {"name": "Assignee", "value": null}
        ]
    }))
    .unwrap();
    assert_eq!(issue.field("State").as_deref(), Some("Done"));
    assert_eq!(issue.field("Spent time").as_deref(), Some("15m"));
    assert_eq!(issue.field("Assignee"), None);
}

#[tokio::test]
async fn finishing_books_before_setting_done() {
    let (youtrack, seen) = youtrack().await;
    let day = DateTime::parse_from_rfc3339("1970-01-01T10:00:00Z")
        .unwrap()
        .to_utc();
    let mut cleared = false;
    let finished = finish(
        &youtrack,
        "MEM-42",
        15,
        day,
        Some("Built it"),
        "Entwicklung",
        || {
            cleared = true;
            Ok(())
        },
    )
    .await
    .unwrap();
    assert!(cleared);
    assert!(finished.warnings.is_empty(), "{:?}", finished.warnings);
    assert_eq!(finished.spent, "15m");
    let seen = seen.lock().unwrap();
    let order: Vec<&str> = seen.iter().map(|(what, _)| what.as_str()).collect();
    assert_eq!(order, ["book MEM-42", "command"]);
    assert_eq!(seen[1].1["query"], "State Done");
}

#[tokio::test]
async fn an_unknown_work_type_leaves_the_ticket_open() {
    let (youtrack, seen) = youtrack().await;
    let mut cleared = false;
    let error = finish(&youtrack, "MEM-42", 15, Utc::now(), None, "Kaffee", || {
        cleared = true;
        Ok(())
    })
    .await
    .unwrap_err();
    assert!(error.to_string().contains("no work item type"), "{error}");
    assert!(!cleared, "the start marker stays for another try");
    assert!(
        seen.lock().unwrap().is_empty(),
        "neither booked nor set to Done"
    );
}

#[tokio::test]
async fn a_failed_check_after_booking_is_only_a_warning() {
    let (youtrack, seen) = youtrack().await;
    let mut cleared = false;
    let finished = finish(&youtrack, "MEM-500", 10, Utc::now(), None, "Testen", || {
        cleared = true;
        Ok(())
    })
    .await
    .unwrap();
    assert!(
        cleared,
        "the marker is gone, so a second call cannot book again"
    );
    assert_eq!(finished.warnings.len(), 1);
    assert!(
        finished.warnings[0].contains("could not check"),
        "{:?}",
        finished.warnings
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].1["text"], "Summary of the ticket");
}

#[test]
fn the_booking_day_follows_local_time() {
    let late = DateTime::parse_from_rfc3339("2026-12-03T23:30:00Z")
        .unwrap()
        .to_utc();
    assert_eq!(
        booking_day(late).to_rfc3339(),
        "2026-12-04T00:00:00+00:00",
        "half past midnight in Berlin"
    );
    let summer = DateTime::parse_from_rfc3339("2026-07-01T21:59:00Z")
        .unwrap()
        .to_utc();
    assert_eq!(
        booking_day(summer).to_rfc3339(),
        "2026-07-01T00:00:00+00:00"
    );
    let summer_night = summer + TimeDelta::minutes(2);
    assert_eq!(
        booking_day(summer_night).to_rfc3339(),
        "2026-07-02T00:00:00+00:00"
    );
}

#[test]
fn windows_booked_on_other_tickets_are_left_out() {
    let root = std::env::temp_dir().join(format!("agent-memory-booked-{}", std::process::id()));
    let dir = root.join("repo");
    fs::create_dir_all(&dir).unwrap();
    let at = |minute: i64| {
        DateTime::parse_from_rfc3339("2026-12-03T10:00:00Z")
            .unwrap()
            .to_utc()
            + TimeDelta::minutes(minute)
    };
    let projects = root.join("projects");
    let slug = crate::worktime::transcript_dir_in(&projects, &dir);
    fs::create_dir_all(&slug).unwrap();
    let lines: String = (0..=40)
        .step_by(5)
        .map(|minute| {
            format!(
                "{{\"type\":\"assistant\",\"timestamp\":\"{}\"}}\n",
                at(minute).to_rfc3339()
            )
        })
        .collect();
    fs::write(slug.join("s.jsonl"), lines).unwrap();

    let marker = StartMarker {
        ticket: "MEM-2".into(),
        started_at: at(0),
        dir: dir.clone(),
        session: None,
    };
    let booked = [
        BookedWindow {
            ticket: "MEM-1".into(),
            from: at(0),
            until: at(30),
        },
        BookedWindow {
            ticket: "MEM-2".into(),
            from: at(0),
            until: at(40),
        },
    ];
    let worked = measure_in(&projects, &[], &marker, at(40), &booked);
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(
        worked,
        TimeDelta::minutes(10),
        "only what MEM-1 did not book"
    );
}
