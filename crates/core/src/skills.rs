//! Skills: versioned folders with a `SKILL.md` and further files, global or bound to a project,
//! distributed to the places where agents load them.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::validate_segment;

/// The file every skill needs, at the top of its folder.
pub const SKILL_FILE: &str = "SKILL.md";
/// Marker written into every folder that agent-memory manages.
pub const MARKER_FILE: &str = ".agent-memory.json";
pub const MAX_FILES: usize = 200;
pub const MAX_BYTES: usize = 1024 * 1024;

/// One file of a skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SkillFile {
    /// Path inside the skill folder, with `/` between folders, like `references/api.md`.
    pub path: String,
    /// The text, or the bytes in base64 when `base64` is set.
    pub content: String,
    #[serde(default)]
    pub base64: bool,
    /// Make the file executable, for scripts.
    #[serde(default)]
    pub executable: bool,
}

impl SkillFile {
    pub fn text(path: impl Into<String>, content: impl Into<String>) -> Self {
        SkillFile {
            path: path.into(),
            content: content.into(),
            base64: false,
            executable: false,
        }
    }

    /// A file from raw bytes: text if it is UTF-8, base64 otherwise.
    pub fn from_bytes(path: impl Into<String>, bytes: Vec<u8>, executable: bool) -> Self {
        let (content, base64) = match String::from_utf8(bytes) {
            Ok(text) if !text.contains('\0') => (text, false),
            Ok(text) => (STANDARD.encode(text), true),
            Err(error) => (STANDARD.encode(error.into_bytes()), true),
        };
        SkillFile {
            path: path.into(),
            content,
            base64,
            executable,
        }
    }

    /// Text with NUL characters cannot be stored as text, so it is kept as base64 instead.
    pub fn encode_if_binary(&mut self) {
        if !self.base64 && self.content.contains('\0') {
            self.content = STANDARD.encode(&self.content);
            self.base64 = true;
        }
    }

    pub fn bytes(&self) -> Result<Vec<u8>, SkillError> {
        if self.base64 {
            STANDARD
                .decode(&self.content)
                .map_err(|_| SkillError::Invalid(format!("`{}` is not valid base64", self.path)))
        } else {
            Ok(self.content.as_bytes().to_vec())
        }
    }
}

/// Request to save a skill as a new version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SaveSkill {
    /// Project the skill belongs to; leave out for a global skill.
    #[serde(default)]
    pub project: Option<String>,
    /// Folder name of the skill: lowercase letters, digits and hyphens.
    pub name: String,
    /// All files of the skill, `SKILL.md` included. Its frontmatter must have a `description`.
    pub files: Vec<SkillFile>,
    /// The version these files were based on. Saving fails if the skill has moved on since,
    /// so that nobody overwrites a newer version by accident.
    #[serde(default)]
    pub base_version: Option<i32>,
}

/// A stored skill with its files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Skill {
    pub project: Option<String>,
    pub name: String,
    pub description: String,
    pub version: i32,
    pub hash: String,
    pub files: Vec<SkillFile>,
    pub author: String,
    pub updated_at: DateTime<Utc>,
}

/// Answer to saving a skill.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedSkill {
    pub skill: Skill,
    /// False when the files were identical to the current version.
    pub changed: bool,
}

/// One version of a skill; the current one is included.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SkillVersion {
    pub version: i32,
    pub description: String,
    pub hash: String,
    pub files: usize,
    pub author: String,
    pub changed_at: DateTime<Utc>,
    pub current: bool,
}

/// A skill without its files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SkillSummary {
    pub project: Option<String>,
    pub name: String,
    pub description: String,
    pub version: i32,
    pub hash: String,
    pub updated_at: DateTime<Utc>,
}

impl SkillSummary {
    pub fn line(&self) -> String {
        format!(
            "- `{}` ({}, version {}): {}",
            self.name,
            self.project.as_deref().unwrap_or("global"),
            self.version,
            self.description
        )
    }
}

/// What the marker file of a managed folder records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marker {
    pub name: String,
    pub project: Option<String>,
    pub version: i32,
    /// Hash of the files as written; a different hash means the folder was changed locally.
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SkillError {
    #[error("{0}")]
    Invalid(String),
}

/// Folders that never belong to a skill: they hold tooling state, not instructions.
pub const SKIPPED_DIRS: &[&str] = &[".git", "node_modules", "__pycache__", "target"];

/// Checks a path inside a skill folder: relative, `/` as separator, no `.` or `..` parts, and
/// no folder that is never read from disk.
pub fn validate_file_path(path: &str) -> Result<(), SkillError> {
    let bad = path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains('\0')
        || path.split('/').next() == Some(MARKER_FILE)
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
        || path
            .split('/')
            .rev()
            .skip(1)
            .any(|folder| SKIPPED_DIRS.contains(&folder));
    if bad {
        return Err(SkillError::Invalid(format!(
            "`{path}` is not a valid file path inside a skill"
        )));
    }
    Ok(())
}

/// Checks a skill's files and returns its description from the frontmatter of `SKILL.md`.
pub fn validate_skill(name: &str, files: &[SkillFile]) -> Result<String, SkillError> {
    validate_segment(name).map_err(|e| SkillError::Invalid(e.to_string()))?;
    if files.len() > MAX_FILES {
        return Err(SkillError::Invalid(format!(
            "a skill has at most {MAX_FILES} files"
        )));
    }
    let mut total = 0;
    let mut seen = std::collections::HashSet::new();
    for file in files {
        validate_file_path(&file.path)?;
        if !seen.insert(file.path.as_str()) {
            return Err(SkillError::Invalid(format!(
                "`{}` appears twice",
                file.path
            )));
        }
        total += file.bytes()?.len();
    }
    // A file cannot also be a folder: `a` and `a/b` together cannot be written to disk.
    for file in files {
        let mut folder = file.path.as_str();
        while let Some((parent, _)) = folder.rsplit_once('/') {
            if seen.contains(parent) {
                return Err(SkillError::Invalid(format!(
                    "`{parent}` is a file, so `{}` cannot be inside it",
                    file.path
                )));
            }
            folder = parent;
        }
    }
    if total > MAX_BYTES {
        return Err(SkillError::Invalid(format!(
            "a skill holds at most {} KiB",
            MAX_BYTES / 1024
        )));
    }
    let skill_md = files
        .iter()
        .find(|f| f.path == SKILL_FILE && !f.base64)
        .ok_or_else(|| SkillError::Invalid(format!("a skill needs a text file `{SKILL_FILE}`")))?;
    let front = frontmatter(&skill_md.content);
    let description = front
        .get("description")
        .map(|d| d.trim().to_owned())
        .filter(|d| !d.is_empty())
        .ok_or_else(|| {
            SkillError::Invalid(format!(
                "the frontmatter of `{SKILL_FILE}` needs a `description`"
            ))
        })?;
    if let Some(declared) = front.get("name")
        && declared.trim() != name
    {
        return Err(SkillError::Invalid(format!(
            "`{SKILL_FILE}` names the skill `{}`, but it is saved as `{name}`",
            declared.trim()
        )));
    }
    Ok(description)
}

/// Reads simple `key: value` lines from a leading `---` block. Quotes around values are removed.
pub fn frontmatter(text: &str) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::new();
    let mut lines = text.lines().peekable();
    if lines.next().map(str::trim) != Some("---") {
        return fields;
    }
    while let Some(line) = lines.next() {
        if line.trim() == "---" {
            break;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if key.starts_with(char::is_whitespace) {
            continue;
        }
        let value = value.trim();
        let value = if let Some(style) = block_style(value) {
            let mut block = Vec::new();
            while let Some(next) = lines.peek() {
                if next.trim() == "---"
                    || !(next.trim().is_empty() || next.starts_with(char::is_whitespace))
                {
                    break;
                }
                block.push(next.trim());
                lines.next();
            }
            join_block(&block, style)
        } else {
            value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
                .unwrap_or(value)
                .to_owned()
        };
        fields.insert(key.trim().to_owned(), value);
    }
    fields
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockStyle {
    /// `>`: lines are joined with spaces, blank lines start a new paragraph.
    Folded,
    /// `|`: lines are kept as they are.
    Literal,
}

/// The block scalar a value like `>`, `|-` or `>+` starts, if any.
fn block_style(value: &str) -> Option<BlockStyle> {
    let mut chars = value.chars();
    let style = match chars.next()? {
        '>' => BlockStyle::Folded,
        '|' => BlockStyle::Literal,
        _ => return None,
    };
    chars
        .all(|c| matches!(c, '-' | '+') || c.is_ascii_digit())
        .then_some(style)
}

fn join_block(lines: &[&str], style: BlockStyle) -> String {
    let text = match style {
        BlockStyle::Literal => lines.join("\n"),
        BlockStyle::Folded => {
            let mut out = String::new();
            for line in lines {
                if line.is_empty() {
                    out.push('\n');
                } else {
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push(' ');
                    }
                    out.push_str(line);
                }
            }
            out
        }
    };
    text.trim().to_owned()
}

/// Hash over paths, contents and executable flags, independent of file order.
pub fn skill_hash(files: &[SkillFile]) -> Result<String, SkillError> {
    let mut sorted: Vec<&SkillFile> = files.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let mut hasher = Sha256::new();
    for file in sorted {
        hasher.update(file.path.as_bytes());
        hasher.update([0]);
        let bytes = file.bytes()?;
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
        hasher.update([u8::from(file.executable)]);
    }
    Ok(hex::encode(hasher.finalize()))
}

impl Skill {
    /// `SKILL.md` in full and the list of the other files.
    pub fn to_markdown(&self) -> String {
        let mut out = format!(
            "Skill `{}` ({}, version {}, updated {} by {})\n\n",
            self.name,
            self.project.as_deref().unwrap_or("global"),
            self.version,
            self.updated_at.format("%Y-%m-%d %H:%M UTC"),
            self.author
        );
        if let Some(skill_md) = self.files.iter().find(|f| f.path == SKILL_FILE) {
            out.push_str(skill_md.content.trim_end());
            out.push('\n');
        }
        let others: Vec<&SkillFile> = self.files.iter().filter(|f| f.path != SKILL_FILE).collect();
        if !others.is_empty() {
            out.push_str("\nOther files (read them with `read_skill` and `file`):\n");
            for file in others {
                let _ = write!(out, "\n- `{}`", file.path);
                if file.base64 {
                    out.push_str(" (binary)");
                }
            }
            out.push('\n');
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill_md(name: &str) -> SkillFile {
        SkillFile::text(
            SKILL_FILE,
            format!("---\nname: {name}\ndescription: \"Deploy to oc\"\n---\n\n# Deploy\n"),
        )
    }

    #[test]
    fn frontmatter_reads_keys_and_strips_quotes() {
        let fields = frontmatter(
            "---\nname: deploy\ndescription: 'Ship it: now'\n  nested: x\n---\nbody: no",
        );
        assert_eq!(fields["name"], "deploy");
        assert_eq!(fields["description"], "Ship it: now");
        assert!(!fields.contains_key("nested") && !fields.contains_key("body"));
        assert!(frontmatter("no frontmatter").is_empty());
    }

    #[test]
    fn files_with_nul_are_kept_as_base64() {
        let file = SkillFile::from_bytes("data.bin", b"a\0b\0c".to_vec(), false);
        assert!(file.base64);
        assert_eq!(file.bytes().unwrap(), b"a\0b\0c");
        let mut sent = SkillFile::text("data.txt", "a\0b");
        sent.encode_if_binary();
        assert!(sent.base64);
        assert_eq!(sent.bytes().unwrap(), b"a\0b");
    }

    #[test]
    fn frontmatter_reads_block_values() {
        let fields = frontmatter(
            "---\nname: deploy\ndescription: >-\n  Roll out the server\n  to oc.\n\n  Only on request.\nnotes: |\n  one\n  two\nlicense: MIT\n---\n",
        );
        assert_eq!(
            fields["description"],
            "Roll out the server to oc.\nOnly on request."
        );
        assert_eq!(fields["notes"], "one\ntwo");
        assert_eq!(fields["license"], "MIT");
        assert_eq!(fields["name"], "deploy");
    }

    #[test]
    fn files_that_cannot_be_written_to_disk_are_refused() {
        for extra in [
            vec![SkillFile::text("a", "x"), SkillFile::text("a/b", "y")],
            vec![
                SkillFile::text("docs/a/b/c.md", "x"),
                SkillFile::text("docs/a", "y"),
            ],
            vec![SkillFile::text("SKILL.md/x", "y")],
            vec![SkillFile::text(".agent-memory.json/x", "y")],
            vec![SkillFile::text("references/target/x.md", "y")],
            vec![SkillFile::text("node_modules/x.js", "y")],
        ] {
            let mut files = vec![skill_md("deploy")];
            files.extend(extra);
            assert!(validate_skill("deploy", &files).is_err(), "{files:?}");
        }
    }

    #[test]
    fn valid_skills_pass_and_return_their_description() {
        let files = vec![
            skill_md("deploy"),
            SkillFile::text("scripts/run.sh", "echo hi"),
        ];
        assert_eq!(validate_skill("deploy", &files).unwrap(), "Deploy to oc");
    }

    #[test]
    fn bad_skills_are_rejected() {
        assert!(validate_skill("deploy", &[]).is_err());
        assert!(validate_skill("Deploy", &[skill_md("Deploy")]).is_err());
        assert!(validate_skill("other", &[skill_md("deploy")]).is_err());
        let no_description = SkillFile::text(SKILL_FILE, "---\nname: deploy\n---\n");
        assert!(validate_skill("deploy", &[no_description]).is_err());
        for path in ["../x", "/etc/passwd", "a//b", "a\\b", "./a", MARKER_FILE] {
            let files = vec![skill_md("deploy"), SkillFile::text(path, "x")];
            assert!(validate_skill("deploy", &files).is_err(), "{path}");
        }
        let twice = vec![skill_md("deploy"), skill_md("deploy")];
        assert!(validate_skill("deploy", &twice).is_err());
    }

    #[test]
    fn hash_ignores_order_but_sees_content_and_mode() {
        let a = vec![skill_md("x"), SkillFile::text("b.txt", "b")];
        let b = vec![SkillFile::text("b.txt", "b"), skill_md("x")];
        assert_eq!(skill_hash(&a).unwrap(), skill_hash(&b).unwrap());
        let mut c = a.clone();
        c[1].executable = true;
        assert_ne!(skill_hash(&a).unwrap(), skill_hash(&c).unwrap());
        let mut d = a.clone();
        d[1].content = "B".into();
        assert_ne!(skill_hash(&a).unwrap(), skill_hash(&d).unwrap());
    }

    #[test]
    fn binary_files_round_trip_through_base64() {
        let file = SkillFile::from_bytes("logo.png", vec![0xff, 0x00, 0x10], false);
        assert!(file.base64);
        assert_eq!(file.bytes().unwrap(), vec![0xff, 0x00, 0x10]);
        let text = SkillFile::from_bytes("a.md", b"hi".to_vec(), true);
        assert!(!text.base64 && text.executable);
    }
}
