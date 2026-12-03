//! Telling the user when a long session has reached a good point for `/clear`: the context is
//! large, everything is committed and no task is waiting. A fresh session gets the working state
//! back from the briefing, while a long one rereads its whole history with every request.

use std::fs;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;

use chrono::{DateTime, Utc};

/// Context size in tokens from which the hint is given, unless the environment says otherwise.
pub const DEFAULT_THRESHOLD: u64 = 150_000;

/// How much of the end of a transcript is read to find the latest request.
const TAIL_BYTES: u64 = 2 * 1024 * 1024;

/// The context size from which to give the hint; `0` turns it off.
pub fn threshold() -> u64 {
    std::env::var("AGENT_MEMORY_CLEAR_HINT_TOKENS")
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(DEFAULT_THRESHOLD)
}

/// Tokens the latest request of the main conversation sent to the model, read from the end of
/// its transcript. Requests of subagents do not count.
pub fn context_tokens(transcript: &Path) -> Option<u64> {
    let mut file = fs::File::open(transcript).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(TAIL_BYTES)))
        .ok()?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).ok()?;
    String::from_utf8_lossy(&tail)
        .lines()
        .rev()
        .find_map(request_tokens)
}

fn request_tokens(line: &str) -> Option<u64> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    if value.get("type")?.as_str()? != "assistant"
        || value
            .get("isSidechain")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
    {
        return None;
    }
    let usage = value.get("message")?.get("usage")?;
    let field = |name: &str| usage.get(name).and_then(serde_json::Value::as_u64);
    let total = field("input_tokens")?
        + field("cache_read_input_tokens").unwrap_or(0)
        + field("cache_creation_input_tokens").unwrap_or(0);
    Some(total)
}

/// Tokens in thousands, for short messages.
pub fn thousands(tokens: u64) -> String {
    format!("{}k", (tokens + 500) / 1000)
}

/// The state of the repository the session works in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repository {
    pub head: String,
    pub committed_at: DateTime<Utc>,
    pub clean: bool,
}

/// The repository at `dir`, if it is one with at least one commit.
pub fn repository(dir: &Path) -> Option<Repository> {
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    let head = git(&["rev-parse", "HEAD"])?;
    let committed_at = DateTime::parse_from_rfc3339(&git(&["log", "-1", "--format=%cI"])?)
        .ok()?
        .to_utc();
    let clean = git(&["status", "--porcelain"])?.is_empty();
    Some(Repository {
        head,
        committed_at,
        clean,
    })
}

/// What is known when an agent stops.
#[derive(Debug, Clone)]
pub struct Situation {
    pub tokens: u64,
    pub threshold: u64,
    pub repository: Repository,
    /// The commit the hint was last given for in this session.
    pub hinted_at: Option<String>,
    /// When the working state was last written, if there is one.
    pub state_saved_at: Option<DateTime<Utc>>,
}

/// The hint for the user, if this is a good point to clear the conversation: the context is
/// large, the work is committed, and the hint was not given for this commit yet.
pub fn hint(situation: &Situation) -> Option<String> {
    if situation.threshold == 0
        || situation.tokens < situation.threshold
        || !situation.repository.clean
        || situation.hinted_at.as_deref() == Some(situation.repository.head.as_str())
    {
        return None;
    }
    let size = thousands(situation.tokens);
    let state_current = situation
        .state_saved_at
        .is_some_and(|saved| saved >= situation.repository.committed_at);
    Some(if state_current {
        format!(
            "Context is at {size} tokens and everything is committed: a good point for /clear. \
             The next session gets the working state back from the briefing."
        )
    } else {
        format!(
            "Context is at {size} tokens and everything is committed. Have the working state \
             saved first (set_state), then /clear: every request rereads the whole conversation."
        )
    })
}

/// Where the commit of the last hint of a session is kept.
pub fn marker(session_id: &str) -> Option<PathBuf> {
    let name: String = session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    (!name.is_empty())
        .then(dirs::cache_dir)
        .flatten()
        .map(|dir| dir.join("agent-memory").join("clear-hint").join(name))
}

/// The status line: project, model and context size, coloured as it nears and passes the
/// threshold.
pub fn status_line(
    project: Option<&str>,
    model: Option<&str>,
    tokens: Option<u64>,
    threshold: u64,
) -> String {
    let mut parts: Vec<String> = [project, model]
        .into_iter()
        .flatten()
        .map(str::to_owned)
        .collect();
    if let Some(tokens) = tokens {
        let text = format!("{} context", thousands(tokens));
        let colour = if threshold == 0 {
            None
        } else if tokens >= threshold {
            Some("31")
        } else if tokens >= threshold / 3 * 2 {
            Some("33")
        } else {
            None
        };
        parts.push(match colour {
            Some(code) if tokens >= threshold => format!("\x1b[{code}m{text} · /clear\x1b[0m"),
            Some(code) => format!("\x1b[{code}m{text}\x1b[0m"),
            None => text,
        });
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;

    use super::*;

    fn situation(tokens: u64) -> Situation {
        Situation {
            tokens,
            threshold: 150_000,
            repository: Repository {
                head: "abc".into(),
                committed_at: DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
                clean: true,
            },
            hinted_at: None,
            state_saved_at: None,
        }
    }

    #[test]
    fn the_hint_comes_once_per_commit_for_large_committed_contexts() {
        assert_eq!(hint(&situation(100_000)), None);
        let large = situation(210_000);
        let text = hint(&large).unwrap();
        assert!(
            text.contains("210k") && text.contains("set_state"),
            "{text}"
        );

        let saved = Situation {
            state_saved_at: Some(large.repository.committed_at + TimeDelta::minutes(1)),
            ..large.clone()
        };
        assert!(!hint(&saved).unwrap().contains("set_state"));

        let dirty = Situation {
            repository: Repository {
                clean: false,
                ..large.repository.clone()
            },
            ..large.clone()
        };
        assert_eq!(hint(&dirty), None);
        let given = Situation {
            hinted_at: Some("abc".into()),
            ..large.clone()
        };
        assert_eq!(hint(&given), None);
        let off = Situation {
            threshold: 0,
            ..large
        };
        assert_eq!(hint(&off), None);
    }

    #[test]
    fn context_is_read_from_the_latest_main_request() {
        let dir = std::env::temp_dir().join(format!("agent-memory-clear-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.jsonl");
        let line = |sidechain: bool, read: u64| {
            format!(
                "{{\"type\":\"assistant\",\"isSidechain\":{sidechain},\"message\":{{\"usage\":\
                 {{\"input_tokens\":2,\"cache_read_input_tokens\":{read},\
                 \"cache_creation_input_tokens\":340}}}}}}\n"
            )
        };
        let text =
            line(false, 1000) + &line(false, 134_435) + &line(true, 5) + "{\"type\":\"user\"}\n";
        fs::write(&path, text).unwrap();
        assert_eq!(context_tokens(&path), Some(134_777));
        assert_eq!(context_tokens(&dir.join("missing.jsonl")), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_status_line_marks_large_contexts() {
        assert_eq!(
            status_line(Some("app"), Some("Opus"), Some(40_000), 150_000),
            "app · Opus · 40k context"
        );
        assert!(status_line(None, None, Some(120_000), 150_000).starts_with("\x1b[33m"));
        assert!(status_line(None, None, Some(160_000), 150_000).contains("/clear"));
        assert_eq!(status_line(Some("app"), None, None, 150_000), "app");
    }
}
