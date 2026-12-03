//! Worked time measured from the transcripts Claude Code writes: the time between consecutive
//! entries counts when the gap is short, and sessions running side by side count once.

use std::fs;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeDelta, Utc};

/// Longer pauses between two transcript entries do not count as work.
pub const MAX_GAP: TimeDelta = TimeDelta::minutes(15);

/// The folder inside `projects` that holds the transcripts of sessions started in `dir`.
pub fn transcript_dir_in(projects: &Path, dir: &Path) -> PathBuf {
    let slug: String = dir
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    projects.join(slug)
}

/// Timestamps of the user's and the agent's messages in one transcript inside `[since, until]`,
/// in order. Other lines, such as summaries written while nobody works, do not count.
fn timestamps(path: &Path, since: DateTime<Utc>, until: DateTime<Utc>) -> Vec<DateTime<Utc>> {
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    let mut stamps: Vec<DateTime<Utc>> = BufReader::new(file)
        .lines()
        .map_while(Result::ok)
        .filter_map(|line| {
            let value: serde_json::Value = serde_json::from_str(&line).ok()?;
            if !matches!(value.get("type")?.as_str()?, "user" | "assistant") {
                return None;
            }
            let stamp = value.get("timestamp")?.as_str()?;
            DateTime::parse_from_rfc3339(stamp).ok().map(|t| t.to_utc())
        })
        .filter(|t| *t >= since && *t <= until)
        .collect();
    stamps.sort();
    stamps
}

/// Stretches of work: from one entry to the next when they are at most `MAX_GAP` apart.
fn spans(stamps: &[DateTime<Utc>]) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
    stamps
        .windows(2)
        .filter(|pair| pair[1] - pair[0] <= MAX_GAP)
        .map(|pair| (pair[0], pair[1]))
        .collect()
}

/// Total length of the spans, with overlapping ones counted once.
fn union_length(mut spans: Vec<(DateTime<Utc>, DateTime<Utc>)>) -> TimeDelta {
    spans.sort();
    let mut total = TimeDelta::zero();
    let mut current: Option<(DateTime<Utc>, DateTime<Utc>)> = None;
    for (start, end) in spans {
        match current {
            Some((from, to)) if start <= to => current = Some((from, to.max(end))),
            Some((from, to)) => {
                total += to - from;
                current = Some((start, end));
            }
            None => current = Some((start, end)),
        }
    }
    if let Some((from, to)) = current {
        total += to - from;
    }
    total
}

/// Transcripts in `dir`.
pub fn transcripts_in(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .collect()
}

/// The transcript of one session, wherever the session was started.
pub fn session_transcripts(projects: &Path, session: &str) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(projects) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.path().join(format!("{session}.jsonl")))
        .filter(|path| path.is_file())
        .collect()
}

/// Where Claude Code keeps the transcripts of all projects.
pub fn projects_dir() -> Option<PathBuf> {
    let config = match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => dirs::home_dir()?.join(".claude"),
    };
    Some(config.join("projects"))
}

/// The transcript at `path` if it is a transcript file inside `projects`, resolved to its real
/// location. Anything else, such as a path a server names outside that folder, is refused.
pub fn transcript_inside(projects: &Path, path: &Path) -> Option<PathBuf> {
    let projects = projects.canonicalize().ok()?;
    let path = path.canonicalize().ok()?;
    (path.starts_with(&projects)
        && path.is_file()
        && path.extension().is_some_and(|ext| ext == "jsonl"))
    .then_some(path)
}

/// A stretch of time from one point to another.
pub type Window = (DateTime<Utc>, DateTime<Utc>);

/// Parts of `span` that lie outside all `excluded` windows.
fn outside(span: Window, excluded: &[Window]) -> Vec<Window> {
    let mut parts = vec![span];
    for &(from, to) in excluded {
        parts = parts
            .into_iter()
            .flat_map(|(start, end)| {
                let mut rest = Vec::new();
                if start < from.min(end) {
                    rest.push((start, from.min(end)));
                }
                if to.max(start) < end {
                    rest.push((to.max(start), end));
                }
                rest
            })
            .collect();
    }
    parts
}

/// Active time in the given transcripts between `since` and `until`, leaving out the `excluded`
/// windows, such as time already booked on another ticket.
pub fn active_time(
    paths: &[PathBuf],
    since: DateTime<Utc>,
    until: DateTime<Utc>,
    excluded: &[Window],
) -> TimeDelta {
    let since_system: std::time::SystemTime = since.into();
    let mut paths = paths.to_vec();
    paths.sort();
    paths.dedup();
    let spans = paths
        .iter()
        .filter(|path| {
            fs::metadata(path)
                .and_then(|m| m.modified())
                .is_ok_and(|modified| modified >= since_system)
        })
        .flat_map(|path| spans(&timestamps(path, since, until)))
        .flat_map(|span| outside(span, excluded))
        .collect();
    union_length(spans)
}

/// Minutes to book: rounded to five, at least five.
pub fn booked_minutes(worked: TimeDelta) -> i64 {
    let minutes = (worked.num_seconds() + 30) / 60;
    ((minutes + 2) / 5 * 5).max(5)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(minute: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000, 0).unwrap() + TimeDelta::minutes(minute)
    }

    #[test]
    fn long_pauses_do_not_count() {
        let stamps = [at(0), at(5), at(10), at(40), at(42)];
        assert_eq!(union_length(spans(&stamps)), TimeDelta::minutes(12));
    }

    #[test]
    fn parallel_sessions_count_once() {
        let first = spans(&[at(0), at(10), at(20)]);
        let second = spans(&[at(5), at(15), at(30)]);
        let all = first.into_iter().chain(second).collect();
        assert_eq!(union_length(all), TimeDelta::minutes(30));
    }

    #[test]
    fn excluded_windows_are_cut_out() {
        assert_eq!(
            outside((at(0), at(30)), &[(at(10), at(20))]),
            [(at(0), at(10)), (at(20), at(30))]
        );
        assert_eq!(outside((at(0), at(30)), &[(at(-5), at(40))]), []);
        assert_eq!(
            outside((at(0), at(30)), &[(at(40), at(50))]),
            [(at(0), at(30))]
        );
        assert_eq!(
            outside((at(0), at(30)), &[(at(-5), at(5)), (at(25), at(35))]),
            [(at(5), at(25))]
        );
    }

    #[test]
    fn booking_rounds_to_five_minutes() {
        assert_eq!(booked_minutes(TimeDelta::zero()), 5);
        assert_eq!(booked_minutes(TimeDelta::minutes(7)), 5);
        assert_eq!(booked_minutes(TimeDelta::minutes(8)), 10);
        assert_eq!(booked_minutes(TimeDelta::seconds(42 * 60 + 40)), 45);
    }

    #[test]
    fn transcripts_are_read_inside_the_window() {
        let dir =
            std::env::temp_dir().join(format!("agent-memory-worktime-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let line = |minute: i64| {
            format!(
                "{{\"type\":\"user\",\"timestamp\":\"{}\"}}\n",
                at(minute).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            )
        };
        let idle = format!(
            "{{\"type\":\"system\",\"subtype\":\"away_summary\",\"timestamp\":\"{}\"}}\n",
            at(14).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        );
        let text: String =
            [0, 3, 6, 60, 61].into_iter().map(line).collect::<String>() + &idle + "not json\n";
        fs::write(dir.join("a.jsonl"), text).unwrap();
        fs::write(dir.join("notes.txt"), line(4)).unwrap();
        let found = transcripts_in(&dir);
        assert_eq!(found, [dir.join("a.jsonl")]);
        assert_eq!(
            active_time(&found, at(2), at(70), &[]),
            TimeDelta::minutes(4)
        );

        let other = dir.join("-elsewhere");
        fs::create_dir_all(&other).unwrap();
        fs::write(
            other.join("s1.jsonl"),
            [7, 8].into_iter().map(line).collect::<String>(),
        )
        .unwrap();
        let session = session_transcripts(&dir, "s1");
        assert_eq!(session, [other.join("s1.jsonl")]);
        let both: Vec<PathBuf> = found.into_iter().chain(session).collect();
        assert_eq!(
            active_time(&both, at(2), at(70), &[]),
            TimeDelta::minutes(5)
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_transcripts_inside_the_projects_folder_are_read() {
        let root = std::env::temp_dir().join(format!("agent-memory-inside-{}", std::process::id()));
        let projects = root.join("projects");
        fs::create_dir_all(projects.join("-repo")).unwrap();
        let inside = projects.join("-repo").join("s1.jsonl");
        fs::write(&inside, "{}\n").unwrap();
        let outside = root.join("secret.jsonl");
        fs::write(&outside, "{}\n").unwrap();
        let other = projects.join("-repo").join("notes.txt");
        fs::write(&other, "x").unwrap();

        assert_eq!(
            transcript_inside(&projects, &inside),
            Some(inside.canonicalize().unwrap())
        );
        assert_eq!(transcript_inside(&projects, &outside), None);
        assert_eq!(transcript_inside(&projects, &other), None);
        let escape = projects
            .join("-repo")
            .join("..")
            .join("..")
            .join("secret.jsonl");
        assert_eq!(transcript_inside(&projects, &escape), None);
        assert_eq!(
            transcript_inside(&projects, Path::new("/etc/hostname")),
            None
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn transcript_dir_follows_the_working_directory() {
        let dir = transcript_dir_in(Path::new("/p"), Path::new("/home/dev/agent-memory"));
        assert_eq!(dir, Path::new("/p/-home-dev-agent-memory"));
    }
}
