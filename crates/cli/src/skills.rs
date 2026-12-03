//! Skill folders on disk: reading them for upload, and writing the stored versions to where
//! agents load them. Only folders with a marker file are ever changed or removed.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use agent_memory_core::skills::{
    MARKER_FILE, Marker, SKIPPED_DIRS, Skill, SkillFile, SkillSummary, skill_hash,
    validate_file_path,
};
use anyhow::{Context, bail};

/// Where global skills live.
pub fn global_root() -> Option<PathBuf> {
    dirs::home_dir().map(|home| home.join(".claude").join("skills"))
}

/// Where the skills of a repository live.
pub fn project_root(repo: &Path) -> PathBuf {
    repo.join(".claude").join("skills")
}

/// Reads every file of a skill folder, without the marker.
pub fn read_folder(dir: &Path) -> anyhow::Result<Vec<SkillFile>> {
    Ok(read_folder_reporting(dir)?.0)
}

/// Reads every file of a skill folder like [`read_folder`] and also names what was left out:
/// tooling folders, links to folders and anything that is neither file nor folder. Links to
/// files are read as the file they point to.
pub fn read_folder_reporting(dir: &Path) -> anyhow::Result<(Vec<SkillFile>, Vec<String>)> {
    let mut files = Vec::new();
    let mut left_out = Vec::new();
    collect(dir, dir, &mut files, &mut left_out)?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    left_out.sort();
    Ok((files, left_out))
}

fn collect(
    root: &Path,
    dir: &Path,
    files: &mut Vec<SkillFile>,
    left_out: &mut Vec<String>,
) -> anyhow::Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("cannot read {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = path
            .strip_prefix(root)?
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if SKIPPED_DIRS.contains(&name.as_str()) {
                left_out.push(format!("{relative}/ (tooling folder)"));
            } else {
                collect(root, &path, files, left_out)?;
            }
            continue;
        }
        // Links count as what they point to; only links to files are followed.
        let Some(metadata) = fs::metadata(&path).ok().filter(fs::Metadata::is_file) else {
            let what = if kind.is_symlink() {
                "link to a folder or to nothing"
            } else {
                "not a regular file"
            };
            left_out.push(format!("{relative} ({what})"));
            continue;
        };
        if relative == MARKER_FILE {
            continue;
        }
        let bytes = fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
        files.push(SkillFile::from_bytes(
            relative,
            bytes,
            is_executable(&metadata),
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn is_executable(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &fs::Metadata) -> bool {
    false
}

pub fn read_marker(dir: &Path) -> Option<Marker> {
    let text = fs::read_to_string(dir.join(MARKER_FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_marker(dir: &Path, marker: &Marker) -> anyhow::Result<()> {
    let text = serde_json::to_string_pretty(marker)?;
    fs::write(dir.join(MARKER_FILE), format!("{text}\n"))?;
    Ok(())
}

/// Records that a folder now matches a stored version, for example after uploading it.
pub fn mark(dir: &Path, skill: &Skill) -> anyhow::Result<()> {
    write_marker(
        dir,
        &Marker {
            name: skill.name.clone(),
            project: skill.project.clone(),
            version: skill.version,
            hash: skill.hash.clone(),
        },
    )
}

/// What is on disk where a skill would go.
#[derive(Debug, PartialEq, Eq)]
pub enum Local {
    Missing,
    /// A folder agent-memory did not write.
    Foreign,
    Managed {
        marker: Marker,
        modified: bool,
    },
}

/// Whether the marker belongs to this folder. A copy of a managed folder under another name
/// carries the original's marker but is not managed.
fn owns(dir: &Path, marker: &Marker) -> bool {
    dir.file_name().is_some_and(|name| *name == *marker.name)
}

pub fn local_state(dir: &Path) -> anyhow::Result<Local> {
    if !dir.exists() {
        return Ok(Local::Missing);
    }
    let Some(marker) = read_marker(dir).filter(|m| owns(dir, m)) else {
        return Ok(Local::Foreign);
    };
    let hash = skill_hash(&read_folder(dir)?)?;
    let modified = hash != marker.hash;
    Ok(Local::Managed { marker, modified })
}

/// Writes a skill into `root/<name>`, replacing a managed folder in one step: the new folder is
/// written next to it first and then moved into place.
pub fn install(root: &Path, skill: &Skill) -> anyhow::Result<PathBuf> {
    fs::create_dir_all(root)?;
    let target = root.join(&skill.name);
    let staging = root.join(format!(".{}.incoming-{}", skill.name, std::process::id()));
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    let written = write_staging(&staging, skill);
    if written.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    written?;
    if target.exists() {
        fs::remove_dir_all(&target)?;
    }
    fs::rename(&staging, &target)?;
    Ok(target)
}

fn write_staging(staging: &Path, skill: &Skill) -> anyhow::Result<()> {
    fs::create_dir_all(staging)?;
    for file in &skill.files {
        validate_file_path(&file.path)?;
        let path = staging.join(&file.path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = fs::File::create(&path)?;
        out.write_all(&file.bytes()?)?;
        set_executable(&path, file.executable)?;
    }
    mark(staging, skill)
}

#[cfg(unix)]
fn set_executable(path: &Path, executable: bool) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    if executable {
        let mut permissions = fs::metadata(path)?.permissions();
        permissions.set_mode(permissions.mode() | 0o755);
        fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn set_executable(_: &Path, _: bool) -> anyhow::Result<()> {
    Ok(())
}

/// What a sync does with one folder.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Install {
        name: String,
    },
    Update {
        name: String,
        from: i32,
        to: i32,
    },
    /// The stored skill was removed and the folder is unchanged.
    Remove {
        name: String,
    },
    /// Left alone, with the reason.
    Skip {
        name: String,
        reason: String,
    },
}

impl Step {
    pub fn name(&self) -> &str {
        match self {
            Step::Install { name }
            | Step::Update { name, .. }
            | Step::Remove { name }
            | Step::Skip { name, .. } => name,
        }
    }
}

/// Compares stored skills of one scope with the folders under its root.
pub fn plan(
    root: &Path,
    remote: &[SkillSummary],
    project: Option<&str>,
) -> anyhow::Result<Vec<Step>> {
    let mut steps = Vec::new();
    for skill in remote.iter().filter(|s| s.project.as_deref() == project) {
        let dir = root.join(&skill.name);
        let step = match local_state(&dir)? {
            Local::Missing => Step::Install {
                name: skill.name.clone(),
            },
            Local::Foreign => Step::Skip {
                name: skill.name.clone(),
                reason: format!(
                    "{} exists and was not written by agent-memory",
                    dir.display()
                ),
            },
            Local::Managed {
                modified: true,
                marker,
            } => Step::Skip {
                name: skill.name.clone(),
                reason: if marker.hash == skill.hash {
                    format!(
                        "changed locally; upload it with `agent-memory skills push {}`",
                        dir.display()
                    )
                } else {
                    format!(
                        "changed locally, and version {} is newer than the local version {}; \
                         merge both by hand, then upload with `agent-memory skills push --force {}`",
                        skill.version,
                        marker.version,
                        dir.display()
                    )
                },
            },
            Local::Managed { marker, .. } if marker.hash == skill.hash => continue,
            Local::Managed { marker, .. } => Step::Update {
                name: skill.name.clone(),
                from: marker.version,
                to: skill.version,
            },
        };
        steps.push(step);
    }

    let Ok(entries) = fs::read_dir(root) else {
        return Ok(steps);
    };
    for entry in entries {
        let dir = entry?.path();
        let Some(marker) = read_marker(&dir) else {
            continue;
        };
        if !owns(&dir, &marker) {
            if marker.project.as_deref() == project {
                let folder = dir
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                steps.push(Step::Skip {
                    name: folder,
                    reason: format!(
                        "copy of the managed skill `{}`; agent-memory leaves it alone. Remove its \
                         `{MARKER_FILE}` to keep it as your own",
                        marker.name
                    ),
                });
            }
            continue;
        }
        if marker.project.as_deref() != project
            || remote
                .iter()
                .any(|s| s.name == marker.name && s.project.as_deref() == project)
        {
            continue;
        }
        let name = marker.name.clone();
        match local_state(&dir)? {
            Local::Managed {
                modified: false, ..
            } => steps.push(Step::Remove { name }),
            _ => steps.push(Step::Skip {
                name,
                reason: "removed from agent-memory but changed locally; left in place".into(),
            }),
        }
    }
    Ok(steps)
}

/// Removes a managed folder.
pub fn uninstall(root: &Path, name: &str) -> anyhow::Result<()> {
    let dir = root.join(name);
    if !read_marker(&dir).is_some_and(|marker| owns(&dir, &marker)) {
        bail!("{} is not managed by agent-memory", dir.display());
    }
    fs::remove_dir_all(dir)?;
    Ok(())
}

/// Adds `/.claude/skills/<name>/` to the repository's local ignore rules.
pub fn exclude_from_git(exclude_file: &Path, name: &str) -> anyhow::Result<()> {
    let line = format!("/.claude/skills/{name}/");
    let current = fs::read_to_string(exclude_file).unwrap_or_default();
    if current.lines().any(|l| l.trim() == line) {
        return Ok(());
    }
    if let Some(parent) = exclude_file.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut text = current;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if !text.contains("# agent-memory skills") {
        text.push_str("# agent-memory skills\n");
    }
    text.push_str(&line);
    text.push('\n');
    fs::write(exclude_file, text)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use agent_memory_core::skills::SKILL_FILE;
    use chrono::Utc;

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "agent-memory-test-{name}-{}-{}",
                std::process::id(),
                Utc::now().timestamp_nanos_opt().unwrap_or_default()
            ));
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn skill(name: &str, version: i32, body: &str) -> Skill {
        let files = vec![
            SkillFile::text(
                SKILL_FILE,
                format!("---\nname: {name}\ndescription: d\n---\n{body}\n"),
            ),
            SkillFile {
                path: "scripts/run.sh".into(),
                content: "echo run".into(),
                base64: false,
                executable: true,
            },
            SkillFile::from_bytes("img/logo.bin", vec![0xff, 0x00], false),
        ];
        Skill {
            project: None,
            name: name.into(),
            description: "d".into(),
            version,
            hash: skill_hash(&files).unwrap(),
            files,
            author: "claude".into(),
            updated_at: Utc::now(),
        }
    }

    fn summary(skill: &Skill) -> SkillSummary {
        SkillSummary {
            project: skill.project.clone(),
            name: skill.name.clone(),
            description: skill.description.clone(),
            version: skill.version,
            hash: skill.hash.clone(),
            updated_at: skill.updated_at,
        }
    }

    #[test]
    fn installed_folders_read_back_identically() {
        let root = TempDir::new("install");
        let deploy = skill("deploy", 1, "v1");
        let dir = install(&root.0, &deploy).unwrap();
        let files = read_folder(&dir).unwrap();
        assert_eq!(skill_hash(&files).unwrap(), deploy.hash);
        assert!(
            files
                .iter()
                .any(|f| f.path == "scripts/run.sh" && f.executable)
        );
        assert_eq!(
            local_state(&dir).unwrap(),
            Local::Managed {
                marker: read_marker(&dir).unwrap(),
                modified: false
            }
        );
    }

    #[cfg(unix)]
    #[test]
    fn links_to_files_are_read_and_left_out_parts_are_named() {
        let root = TempDir::new("links");
        let dir = root.0.join("tg");
        fs::create_dir_all(dir.join("references").join("target")).unwrap();
        fs::create_dir_all(dir.join("shared")).unwrap();
        fs::write(dir.join("SKILL.md"), "---\nname: tg\ndescription: d\n---\n").unwrap();
        fs::write(
            dir.join("references").join("target").join("x.md"),
            "build output",
        )
        .unwrap();
        fs::write(dir.join("shared").join("notes.md"), "notes").unwrap();
        std::os::unix::fs::symlink(dir.join("shared").join("notes.md"), dir.join("linked.md"))
            .unwrap();
        std::os::unix::fs::symlink(dir.join("shared"), dir.join("linked-folder")).unwrap();

        let (files, left_out) = read_folder_reporting(&dir).unwrap();
        let paths: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["SKILL.md", "linked.md", "shared/notes.md"]);
        assert_eq!(files[1].content, "notes");
        assert_eq!(
            left_out,
            [
                "linked-folder (link to a folder or to nothing)",
                "references/target/ (tooling folder)"
            ]
        );
        // What is read can be stored: the server applies the same rules.
        agent_memory_core::skills::validate_skill("tg", &files).unwrap();
    }

    #[test]
    fn a_copied_managed_folder_is_left_alone() {
        let root = TempDir::new("copied");
        let multi = skill("multi", 1, "v1");
        install(&root.0, &multi).unwrap();
        let copy = root.0.join("multi-backup");
        fs::create_dir_all(&copy).unwrap();
        for entry in fs::read_dir(root.0.join("multi")).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                fs::copy(entry.path(), copy.join(entry.file_name())).unwrap();
            }
        }
        assert!(matches!(local_state(&copy).unwrap(), Local::Foreign));

        // The skill is removed on the server: only the original goes, once.
        let steps = plan(&root.0, &[], None).unwrap();
        let removals: Vec<&Step> = steps
            .iter()
            .filter(|s| matches!(s, Step::Remove { .. }))
            .collect();
        assert_eq!(removals.len(), 1, "{steps:?}");
        assert_eq!(removals[0].name(), "multi");
        assert!(steps.iter().any(|s| matches!(
            s,
            Step::Skip { name, reason } if name == "multi-backup" && reason.contains("copy of")
        )));
        for step in &steps {
            if let Step::Remove { name } = step {
                uninstall(&root.0, name).unwrap();
            }
        }
        assert!(copy.exists());
        assert!(uninstall(&root.0, "multi-backup").is_err());
    }

    #[test]
    fn a_failed_install_leaves_nothing_behind() {
        let root = TempDir::new("failed");
        let mut broken = skill("broken", 1, "v1");
        broken.files.push(SkillFile::text("a", "file"));
        broken.files.push(SkillFile::text("a/b", "inside a file"));
        assert!(install(&root.0, &broken).is_err());
        let left: Vec<_> = fs::read_dir(&root.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert!(left.is_empty(), "{left:?}");
    }

    #[test]
    fn sync_plan_installs_updates_and_leaves_foreign_and_changed_folders() {
        let root = TempDir::new("plan");
        let deploy_v1 = skill("deploy", 1, "v1");
        let review = skill("review", 1, "v1");
        let gone = skill("gone", 1, "v1");
        let edited = skill("edited", 1, "v1");
        install(&root.0, &deploy_v1).unwrap();
        install(&root.0, &gone).unwrap();
        install(&root.0, &edited).unwrap();
        fs::write(root.0.join("edited").join(SKILL_FILE), "changed by hand").unwrap();
        fs::create_dir_all(root.0.join("graphify")).unwrap();
        fs::write(root.0.join("graphify").join(SKILL_FILE), "foreign").unwrap();

        let deploy_v2 = skill("deploy", 2, "v2");
        let graphify = skill("graphify", 1, "mine");
        let remote: Vec<SkillSummary> = [&deploy_v2, &review, &edited, &graphify]
            .into_iter()
            .map(summary)
            .collect();
        let mut steps = plan(&root.0, &remote, None).unwrap();
        steps.sort_by_key(|s| format!("{s:?}"));
        assert!(steps.contains(&Step::Install {
            name: "review".into()
        }));
        assert!(steps.contains(&Step::Update {
            name: "deploy".into(),
            from: 1,
            to: 2
        }));
        assert!(steps.contains(&Step::Remove {
            name: "gone".into()
        }));
        assert!(steps.iter().any(
            |s| matches!(s, Step::Skip { name, reason } if name == "edited" && reason.contains("changed locally"))
        ));
        assert!(steps.iter().any(
            |s| matches!(s, Step::Skip { name, reason } if name == "graphify" && reason.contains("not written"))
        ));
        assert_eq!(steps.len(), 5);

        // Skills of another scope are not touched.
        assert!(plan(&root.0, &remote, Some("app")).unwrap().is_empty());
        assert!(uninstall(&root.0, "graphify").is_err());
        uninstall(&root.0, "gone").unwrap();
        assert!(!root.0.join("gone").exists());
    }

    #[test]
    fn git_exclude_gets_one_line_per_skill() {
        let dir = TempDir::new("exclude");
        let file = dir.0.join("info").join("exclude");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "*.log").unwrap();
        exclude_from_git(&file, "deploy").unwrap();
        exclude_from_git(&file, "deploy").unwrap();
        exclude_from_git(&file, "review").unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "*.log\n# agent-memory skills\n/.claude/skills/deploy/\n/.claude/skills/review/\n"
        );
    }
}
