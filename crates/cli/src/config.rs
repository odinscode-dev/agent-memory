//! Where the server is and how to authenticate: flags, environment, then the config file.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

pub const DEFAULT_URL: &str = "http://127.0.0.1:7600";

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct FileConfig {
    pub url: Option<String>,
    pub token: Option<String>,
    /// Access to the ticket system.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tickets: Option<crate::tickets::TicketConfig>,
}

pub fn path() -> anyhow::Result<PathBuf> {
    Ok(dirs::config_dir()
        .context("cannot find the configuration directory")?
        .join("agent-memory")
        .join("config.toml"))
}

pub fn load() -> anyhow::Result<FileConfig> {
    let path = path()?;
    match fs::read_to_string(&path) {
        Ok(text) => {
            toml::from_str(&text).with_context(|| format!("cannot parse {}", path.display()))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(FileConfig::default()),
        Err(error) => Err(error).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// Writes the config file readable by the owner only, since it holds the token.
pub fn save(config: &FileConfig) -> anyhow::Result<PathBuf> {
    let path = path()?;
    save_to(&path, config)?;
    Ok(path)
}

/// Writes a new file next to the old one with owner-only permissions and moves it into place,
/// so that the token is never readable by others, even if the old file was.
fn save_to(path: &std::path::Path, config: &FileConfig) -> anyhow::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;

    let Some(dir) = path.parent() else {
        bail!("invalid configuration path {}", path.display());
    };
    fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let temporary = dir.join(format!(".config.toml.{}.tmp", std::process::id()));
    let _ = fs::remove_file(&temporary);
    let written = (|| -> anyhow::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)
            .with_context(|| format!("cannot write {}", temporary.display()))?;
        file.write_all(toml::to_string(config)?.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary, path)
            .with_context(|| format!("cannot replace {}", path.display()))?;
        Ok(())
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[test]
    fn saving_makes_an_existing_file_private() {
        let dir = std::env::temp_dir().join(format!("agent-memory-config-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        fs::write(&path, "old = true\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();

        save_to(&path, &FileConfig::default()).unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(!fs::read_to_string(&path).unwrap().contains("old"));
        assert_eq!(
            fs::read_dir(&dir).unwrap().count(),
            1,
            "temporary file left behind"
        );
        fs::remove_dir_all(&dir).unwrap();
    }
}
