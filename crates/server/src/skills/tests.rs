use agent_memory_core::skills::{SKILL_FILE, SaveSkill, SkillFile};
use sqlx::PgPool;

use super::*;
use crate::embed::Embedder;
use crate::store::INITIAL_TENANT;

fn store(pool: PgPool) -> Store {
    Store::new(pool, Embedder::hashing()).in_tenant(INITIAL_TENANT)
}

fn save(project: Option<&str>, name: &str, description: &str) -> SaveSkill {
    SaveSkill {
        project: project.map(Into::into),
        name: name.into(),
        files: vec![
            SkillFile::text(
                SKILL_FILE,
                format!("---\nname: {name}\ndescription: {description}\n---\n\n# {name}\n"),
            ),
            SkillFile::text("scripts/run.sh", "echo run"),
        ],
        base_version: None,
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn saving_versions_and_unchanged_files(pool: PgPool) {
    let store = store(pool.clone());
    let (first, changed) = store
        .save_skill("claude", save(None, "deploy", "Deploy the server to oc"))
        .await
        .unwrap();
    assert!(changed);
    assert_eq!(
        (first.version, first.description.as_str()),
        (1, "Deploy the server to oc")
    );
    assert_eq!(first.files.len(), 2);

    let (same, changed) = store
        .save_skill("claude", save(None, "deploy", "Deploy the server to oc"))
        .await
        .unwrap();
    assert!(!changed);
    assert_eq!(same.version, 1);

    let mut newer = save(None, "deploy", "Deploy the server to oc, then check health");
    newer.base_version = Some(1);
    let (second, changed) = store.save_skill("odin", newer).await.unwrap();
    assert!(changed);
    assert_eq!((second.version, second.author.as_str()), (2, "odin"));
    let kept: i64 = sqlx::query_scalar("select count(*) from skill_versions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kept, 1);

    // The same files on top of an old version are no conflict.
    let mut again = save(None, "deploy", "Deploy the server to oc, then check health");
    again.base_version = Some(1);
    let (unchanged, changed) = store.save_skill("claude", again).await.unwrap();
    assert!(!changed);
    assert_eq!(unchanged.version, 2);
    assert!(matches!(
        store.save_skill("claude", save(Some(""), "deploy", "x")).await,
        Err(StoreError::Invalid(m)) if m.contains("must not be empty")
    ));

    // Saving on top of an old version is refused.
    let mut stale = save(None, "deploy", "Something else");
    stale.base_version = Some(1);
    assert!(matches!(
        store.save_skill("claude", stale).await,
        Err(StoreError::Invalid(m)) if m.contains("version 2")
    ));
    assert!(
        store
            .save_skill("claude", save(None, "Bad Name", "x"))
            .await
            .is_err()
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn project_skills_come_before_global_ones(pool: PgPool) {
    let store = store(pool);
    store
        .save_skill("claude", save(None, "deploy", "Deploy anything"))
        .await
        .unwrap();
    store
        .save_skill("claude", save(Some("app"), "deploy", "Deploy the app"))
        .await
        .unwrap();
    store
        .save_skill("claude", save(Some("other"), "review", "Review other code"))
        .await
        .unwrap();

    let skill = store.read_skill("deploy", Some("app"), true).await.unwrap();
    assert_eq!(skill.project.as_deref(), Some("app"));
    let skill = store.read_skill("deploy", Some("web"), true).await.unwrap();
    assert_eq!(skill.project, None);
    assert!(
        store
            .read_skill("deploy", Some("web"), false)
            .await
            .is_err()
    );

    let listed: Vec<(Option<String>, String)> = store
        .list_skills(Some("app"))
        .await
        .unwrap()
        .into_iter()
        .map(|s| (s.project, s.name))
        .collect();
    assert_eq!(
        listed,
        vec![
            (Some("app".to_owned()), "deploy".to_owned()),
            (None, "deploy".to_owned())
        ]
    );
    assert_eq!(store.list_skills(None).await.unwrap().len(), 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn search_and_remove(pool: PgPool) {
    let store = store(pool);
    store
        .save_skill("claude", save(None, "deploy", "Deploy the server to oc"))
        .await
        .unwrap();
    store
        .save_skill(
            "claude",
            save(None, "release-notes", "Write release notes from git log"),
        )
        .await
        .unwrap();
    let hits = store
        .search_skills("release notes", None, None)
        .await
        .unwrap();
    assert_eq!(hits[0].name, "release-notes");

    store.remove_skill("deploy", None).await.unwrap();
    assert!(store.read_skill("deploy", None, false).await.is_err());
    assert_eq!(store.list_skills(None).await.unwrap().len(), 1);
    assert!(store.remove_skill("deploy", None).await.is_err());

    // Saving brings a removed skill back as a new version.
    let (back, changed) = store
        .save_skill("claude", save(None, "deploy", "Deploy the server to oc"))
        .await
        .unwrap();
    assert!(changed);
    assert_eq!(back.version, 2);
}

#[sqlx::test(migrations = "./migrations")]
async fn briefing_lists_the_skills_of_the_project(pool: PgPool) {
    let store = store(pool);
    let empty = store.context("app").await.unwrap();
    assert!(!empty.contains("## Skills"));
    store
        .save_skill("claude", save(None, "release-notes", "Write release notes"))
        .await
        .unwrap();
    store
        .save_skill("claude", save(Some("app"), "deploy", "Deploy the app"))
        .await
        .unwrap();
    store
        .save_skill("claude", save(Some("other"), "secret", "Not for app"))
        .await
        .unwrap();
    let briefing = store.context("app").await.unwrap();
    assert!(briefing.contains("## Skills"), "{briefing}");
    assert!(
        briefing.contains("- `deploy` (app): Deploy the app"),
        "{briefing}"
    );
    assert!(briefing.contains("- `release-notes` (global): Write release notes"));
    assert!(!briefing.contains("secret"));
    assert!(!briefing.contains("Nothing stored"));
}

#[test]
fn shorten_cuts_long_descriptions() {
    assert_eq!(shorten(" short ", 10), "short");
    assert_eq!(shorten("abcdefghijkl", 6), "abcde…");
}

#[sqlx::test(migrations = "./migrations")]
async fn distant_vector_matches_are_cut_off_but_words_still_match(pool: PgPool) {
    let store = store(pool.clone());
    store
        .save_skill("claude", save(None, "deploy", "Deploy the server to oc"))
        .await
        .unwrap();
    // Shares no word with the skill: the vector match is far away and dropped.
    assert!(
        store
            .search_skills("zebra quartz", None, None)
            .await
            .unwrap()
            .is_empty()
    );
    // A matching word still finds it through full text.
    assert_eq!(
        store
            .search_skills("zebra deploy", None, None)
            .await
            .unwrap()[0]
            .name,
        "deploy"
    );
    // Without a cutoff every vector match counts again.
    let loose = Store::new(pool, Embedder::hashing())
        .in_tenant(INITIAL_TENANT)
        .with_vector_max_distance(2.0)
        .unwrap();
    assert_eq!(
        loose
            .search_skills("zebra quartz", None, None)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[sqlx::test(migrations = "./migrations")]
async fn vector_cutoff_must_be_a_cosine_distance(pool: PgPool) {
    for bad in [0.0, -0.1, 2.5, f64::NAN] {
        assert!(
            Store::new(pool.clone(), Embedder::hashing())
                .in_tenant(INITIAL_TENANT)
                .with_vector_max_distance(bad)
                .is_err(),
            "{bad}"
        );
    }
}

#[sqlx::test(migrations = "./migrations")]
async fn older_versions_are_listed_read_and_restored(pool: PgPool) {
    let store = store(pool);
    store
        .save_skill("a", save(Some("app"), "deploy", "First way"))
        .await
        .unwrap();
    store
        .save_skill("b", save(Some("app"), "deploy", "Second way"))
        .await
        .unwrap();

    let versions = store.skill_versions("deploy", Some("app")).await.unwrap();
    let seen: Vec<(i32, &str, bool)> = versions
        .iter()
        .map(|v| (v.version, v.description.as_str(), v.current))
        .collect();
    assert_eq!(seen, [(2, "Second way", true), (1, "First way", false)]);
    assert_eq!(versions[1].files, 2);

    let old = store
        .read_skill_version("deploy", Some("app"), 1)
        .await
        .unwrap();
    assert_eq!((old.version, old.author.as_str()), (1, "a"));
    assert!(old.files[0].content.contains("First way"));

    let (restored, changed) = store
        .restore_skill("c", "deploy", Some("app"), 1)
        .await
        .unwrap();
    assert!(changed);
    assert_eq!(
        (restored.version, restored.description.as_str()),
        (3, "First way")
    );
    let current = store
        .read_skill("deploy", Some("app"), false)
        .await
        .unwrap();
    assert_eq!((current.version, current.author.as_str()), (3, "c"));

    assert!(matches!(
        store.read_skill_version("deploy", Some("app"), 9).await,
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        store.skill_versions("deploy", None).await,
        Err(StoreError::NotFound(_))
    ));
}

#[sqlx::test(migrations = "./migrations")]
async fn tenants_can_have_skills_of_the_same_name(pool: PgPool) {
    let odin = store(pool);
    let other = odin.in_tenant(odin.create_tenant("other").await.unwrap());
    odin.save_skill("odin", save(None, "deploy", "Deploy the odin way"))
        .await
        .unwrap();
    other
        .save_skill("guest", save(None, "deploy", "Deploy the guest way"))
        .await
        .unwrap();
    other
        .save_skill(
            "guest",
            save(Some("shared"), "deploy", "Deploy shared the guest way"),
        )
        .await
        .unwrap();

    let mine = odin.read_skill("deploy", None, false).await.unwrap();
    let theirs = other.read_skill("deploy", None, false).await.unwrap();
    assert_eq!(mine.description, "Deploy the odin way");
    assert_eq!(theirs.description, "Deploy the guest way");
    assert_eq!(odin.list_skills(Some("shared")).await.unwrap().len(), 1);
    assert_eq!(other.list_skills(Some("shared")).await.unwrap().len(), 2);
}
