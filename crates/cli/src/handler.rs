//! The `agent-memory://` link: the web interface opens it, the desktop starts the CLI once with
//! it, and the CLI carries out a condense request the server holds for it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use agent_memory_core::condense::{CondenseRequest, CondenseStatus};
use anyhow::{Context, bail};
use uuid::Uuid;

pub const SCHEME: &str = "agent-memory";
const DESKTOP_FILE: &str = "agent-memory-handler.desktop";

/// The condense request a link asks for. Any other link is refused.
pub fn parse_link(link: &str) -> anyhow::Result<Uuid> {
    let url = reqwest::Url::parse(link).with_context(|| format!("`{link}` is not a link"))?;
    if url.scheme() != SCHEME {
        bail!("`{link}` is not an {SCHEME}:// link");
    }
    let action = url.host_str().unwrap_or_default();
    if action != "condense" {
        bail!("unknown action `{action}`; only `condense` is accepted");
    }
    let mut request = None;
    for (key, value) in url.query_pairs() {
        match key.as_ref() {
            "request" if request.is_none() => {
                request = Some(
                    Uuid::parse_str(&value)
                        .with_context(|| format!("`{value}` is not a request id"))?,
                );
            }
            other => bail!("unexpected parameter `{other}`"),
        }
    }
    request.context("the link names no condense request")
}

/// A request can be carried out only while it waits.
pub fn check_waiting(request: &CondenseRequest) -> anyhow::Result<()> {
    if request.status != CondenseStatus::Waiting {
        bail!(
            "condense request {} is {}, not waiting",
            request.id,
            request.status.as_str()
        );
    }
    Ok(())
}

fn applications_dir() -> anyhow::Result<PathBuf> {
    Ok(dirs::data_dir()
        .context("cannot find the data directory")?
        .join("applications"))
}

/// Where a run started from a link writes its output.
pub fn log_path() -> anyhow::Result<PathBuf> {
    Ok(dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .context("cannot find a directory for local state")?
        .join("agent-memory")
        .join("condense.log"))
}

/// The desktop entry that hands `agent-memory://` links to this executable.
pub fn desktop_entry(executable: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=agent-memory\n\
         Comment=Condense agent sessions when the web interface asks\n\
         Exec=\"{}\" open %u\nTerminal=false\nNoDisplay=true\n\
         MimeType=x-scheme-handler/{SCHEME};\n",
        executable.display()
    )
}

fn run_quietly(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Registers the handler for the current user.
pub fn install(executable: &Path) -> anyhow::Result<PathBuf> {
    let dir = applications_dir()?;
    fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let path = dir.join(DESKTOP_FILE);
    fs::write(&path, desktop_entry(executable))
        .with_context(|| format!("cannot write {}", path.display()))?;
    let mime = format!("x-scheme-handler/{SCHEME}");
    if !run_quietly("xdg-mime", &["default", DESKTOP_FILE, &mime]) {
        bail!(
            "wrote {} but `xdg-mime default {DESKTOP_FILE} {mime}` failed",
            path.display()
        );
    }
    run_quietly("update-desktop-database", &[&dir.to_string_lossy()]);
    Ok(path)
}

/// Removes the handler of the current user.
pub fn remove() -> anyhow::Result<PathBuf> {
    let dir = applications_dir()?;
    let path = dir.join(DESKTOP_FILE);
    match fs::remove_file(&path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(error).with_context(|| format!("cannot remove {}", path.display()));
        }
        _ => {}
    }
    run_quietly("update-desktop-database", &[&dir.to_string_lossy()]);
    Ok(path)
}

/// The error the latest run in the log ended with.
pub fn last_error(log: &str) -> Option<String> {
    let run = log.rsplit("\n== ").next().unwrap_or(log);
    run.lines()
        .rev()
        .find_map(|line| line.strip_prefix("Error: "))
        .map(str::to_owned)
}

/// Shows a desktop notification if `notify-send` is there.
pub fn notify(summary: &str, body: &str) {
    run_quietly("notify-send", &["--app-name=agent-memory", summary, body]);
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0192d4c2-0000-7000-8000-000000000000";

    #[test]
    fn a_condense_link_names_its_request() {
        let id = parse_link(&format!("agent-memory://condense?request={ID}")).unwrap();
        assert_eq!(id.to_string(), ID);
    }

    #[test]
    fn other_links_are_refused() {
        for link in [
            format!("agent-memory://forget?request={ID}"),
            format!("https://condense?request={ID}"),
            "agent-memory://condense".to_owned(),
            "agent-memory://condense?request=../../etc".to_owned(),
            format!("agent-memory://condense?request={ID}&project=x"),
            format!("agent-memory://condense?request={ID}&request={ID}"),
            "not a link".to_owned(),
        ] {
            assert!(parse_link(&link).is_err(), "{link} was accepted");
        }
    }

    #[test]
    fn only_a_waiting_request_runs() {
        let mut request = CondenseRequest {
            id: Uuid::parse_str(ID).unwrap(),
            project: None,
            session: None,
            status: CondenseStatus::Waiting,
            requested_by: "web".into(),
            requested_at: chrono::Utc::now(),
            started_at: None,
            finished_at: None,
            runner: None,
            sessions: 0,
            entries: 0,
            error: None,
            note: None,
        };
        assert!(check_waiting(&request).is_ok());
        for status in [
            CondenseStatus::Running,
            CondenseStatus::Done,
            CondenseStatus::Failed,
            CondenseStatus::Expired,
        ] {
            request.status = status;
            assert!(check_waiting(&request).is_err(), "{status:?}");
        }
    }

    #[test]
    fn the_last_run_names_its_error() {
        let log = "\n== first\nError: old\n\n== second\nProject demo:\nError: request is done\n";
        assert_eq!(last_error(log).as_deref(), Some("request is done"));
        assert_eq!(last_error("\n== third\nCondensed 1 session(s)\n"), None);
    }

    #[test]
    fn the_desktop_entry_passes_the_link_to_open() {
        let entry = desktop_entry(Path::new("/usr/local/bin/agent-memory"));
        assert!(entry.contains("Exec=\"/usr/local/bin/agent-memory\" open %u"));
        assert!(entry.contains("MimeType=x-scheme-handler/agent-memory;"));
    }
}
