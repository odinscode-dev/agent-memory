//! Works out which project a directory belongs to.

use std::path::{Path, PathBuf};
use std::process::Command;

use agent_memory_core::validate_segment;

/// Runs git in a directory and returns its trimmed output, if it succeeded.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Root directory of the Git repository that contains `dir`.
pub fn repo_root(dir: &Path) -> Option<PathBuf> {
    git(dir, &["rev-parse", "--show-toplevel"]).map(PathBuf::from)
}

/// The file with the repository's local ignore rules, which are not committed.
pub fn exclude_file(root: &Path) -> Option<PathBuf> {
    let path = PathBuf::from(git(root, &["rev-parse", "--git-path", "info/exclude"])?);
    Some(if path.is_absolute() {
        path
    } else {
        root.join(path)
    })
}

/// Full hash of the checked-out commit.
pub fn head(root: &Path) -> Option<String> {
    git(root, &["rev-parse", "HEAD"])
}

/// Whether commit `older` is an ancestor of `newer`, or the same commit. False if either is
/// unknown to the repository.
pub fn is_ancestor(root: &Path, older: &str, newer: &str) -> bool {
    git(root, &["merge-base", "--is-ancestor", older, newer]).is_some()
}

/// Number of commits that `to` has on top of `from`.
pub fn commits_between(root: &Path, from: &str, to: &str) -> Option<u32> {
    git(root, &["rev-list", "--count", &format!("{from}..{to}")])?
        .parse()
        .ok()
}

/// Project name for a directory: the name of its Git repository, or of the directory itself.
/// A linked worktree belongs to the repository it was created from; a submodule is a project
/// of its own.
pub fn detect(dir: &Path) -> Option<String> {
    let name = match repo_root(dir) {
        Some(root) => repository_name(dir, &root)?,
        None => dir.file_name()?.to_string_lossy().into_owned(),
    };
    sanitize(&name)
}

/// Name of the repository a checkout belongs to, from the Git directory its worktrees share.
fn repository_name(dir: &Path, root: &Path) -> Option<String> {
    let checkout = || Some(root.file_name()?.to_string_lossy().into_owned());
    let Some(common) = git(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ) else {
        return checkout();
    };
    let common = PathBuf::from(common);
    let file_name = common.file_name()?.to_string_lossy().into_owned();
    if file_name == ".git" {
        // `<repo>/.git`: the main checkout of the repository, wherever this worktree lives.
        return Some(common.parent()?.file_name()?.to_string_lossy().into_owned());
    }
    if let Some(bare) = file_name.strip_suffix(".git").filter(|n| !n.is_empty()) {
        // A bare repository `<name>.git` with worktrees.
        return Some(bare.to_owned());
    }
    // Submodules keep their Git directory under the parent's `.git/modules`; they are named
    // after their own checkout.
    checkout()
}

/// Turns a directory name into a valid project name.
pub fn sanitize(name: &str) -> Option<String> {
    let mut out = String::with_capacity(name.len());
    for c in name.chars().flat_map(char::to_lowercase) {
        let replacement = match c {
            'ä' => Some("ae"),
            'ö' => Some("oe"),
            'ü' => Some("ue"),
            'ß' => Some("ss"),
            _ => None,
        };
        if let Some(replacement) = replacement {
            out.push_str(replacement);
        } else if c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c) {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out
        .trim_start_matches(|c: char| !c.is_ascii_alphanumeric())
        .trim_end_matches('-')
        .to_owned();
    validate_segment(&out).ok().map(|()| out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_lowercases_and_replaces_invalid_characters() {
        assert_eq!(sanitize("agent-memory").as_deref(), Some("agent-memory"));
        assert_eq!(
            sanitize("My Project (v2)").as_deref(),
            Some("my-project-v2")
        );
        assert_eq!(sanitize(".hidden_dir").as_deref(), Some("hidden_dir"));
        assert_eq!(sanitize("Übungsmaß").as_deref(), Some("uebungsmass"));
        assert_eq!(sanitize("---"), None);
    }

    fn run_git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=test", "-c", "user.email=test@example.org"])
            .args([
                "-c",
                "protocol.file.allow=always",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&status.stderr)
        );
    }

    #[test]
    fn ancestry_tells_older_from_newer_commits() {
        let repo =
            std::env::temp_dir().join(format!("agent-memory-ancestry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).unwrap();
        run_git(&repo, &["init", "-q"]);
        run_git(&repo, &["commit", "-q", "--allow-empty", "-m", "one"]);
        let first = head(&repo).unwrap();
        run_git(&repo, &["commit", "-q", "--allow-empty", "-m", "two"]);
        let second = head(&repo).unwrap();

        assert!(is_ancestor(&repo, &first, &second));
        assert!(!is_ancestor(&repo, &second, &first));
        assert!(!is_ancestor(
            &repo,
            "0123456789abcdef0123456789abcdef01234567",
            &second
        ));
        assert_eq!(commits_between(&repo, &first, &second), Some(1));
        std::fs::remove_dir_all(&repo).unwrap();
    }

    #[test]
    fn worktrees_share_the_name_and_submodules_keep_their_own() {
        let root =
            std::env::temp_dir().join(format!("agent-memory-worktree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let main = root.join("main-proj");
        let library = root.join("library");
        for repo in [&main, &library] {
            std::fs::create_dir_all(repo).unwrap();
            run_git(repo, &["init", "-q"]);
            run_git(repo, &["commit", "-q", "--allow-empty", "-m", "start"]);
        }
        run_git(&main, &["worktree", "add", "-q", "../feature-x"]);
        run_git(
            &main,
            &[
                "submodule",
                "add",
                "-q",
                library.to_str().unwrap(),
                "vendor/lib",
            ],
        );

        assert_eq!(detect(&main).as_deref(), Some("main-proj"));
        assert_eq!(
            detect(&root.join("feature-x")).as_deref(),
            Some("main-proj")
        );
        let nested = main.join("vendor").join("lib");
        assert_eq!(detect(&nested).as_deref(), Some("lib"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn detect_uses_the_repository_root_name() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let expected = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .and_then(Path::file_name)
            .and_then(|n| sanitize(&n.to_string_lossy()));
        assert_eq!(detect(here), expected);
    }
}
