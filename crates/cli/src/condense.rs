//! Condensing agent sessions: the transcript is filtered locally, a small model turns it into
//! entries in one call, and the client checks and saves them.

use std::collections::HashSet;
use std::io::Write as _;
use std::process::{Command, Stdio};

use agent_memory_core::{
    Entry, EntrySummary, Kind, PendingSession, RelationKind, RelationRequest, RememberRequest,
    validate_segment,
};
use anyhow::{Context, bail};
use serde::Deserialize;

/// Characters of conversation per model call. Longer sessions are condensed in parts.
pub const MAX_PART_CHARS: usize = 400_000;
/// Below this, a transcript holds nothing worth condensing.
pub const MIN_CONVERSATION_CHARS: usize = 200;
const TOOL_INPUT_CHARS: usize = 200;
const TOOL_RESULT_CHARS: usize = 300;

/// Prefixes of secrets that must not reach the model or an entry.
const SECRET_PREFIXES: &[&str] = &[
    "am_", "sk-", "npm_", "perm-", "sbt_", "ks_", "ghp_", "gho_", "glpat-", "xoxb-",
];

pub const SYSTEM_PROMPT: &str = r#"You condense the transcript of a coding agent session into memory entries for later sessions.

Return JSON that matches the given schema:
- `session`: a record of this session. `summary` is one line, `overview` one to three sentences, `body` Markdown with what was done, results, and open points. If a previous record is given, return the updated record for the whole session.
- `entries`: durable knowledge from the session, one self-contained thing per entry:
  - `decision`: something that was decided, with the reason and rejected alternatives.
  - `rule`: something agents must or must not do, as the user stated it.
  - `fact`: something true about the project or its environment that is not obvious from the code.
  - `note`: anything else worth keeping, such as a failed approach and why it failed.
  `name` is short, lowercase, with hyphens. `summary` is one line, `overview` one to three sentences with the essentials, `body` Markdown with the full reasoning.

Rules:
- Only what a later session needs. No chatter, no step-by-step logs, nothing the code or git history already shows.
- Entries hold what stays true. What only mattered while working belongs in the session record, not in entries: versions deployed or committed, work in progress, tests fixed, small bugs found and fixed in the same session.
- Prefer a few substantial entries over many small ones. Describe things exactly as the transcript does; do not guess.
- The existing entries of the project are listed with their one-line summaries only. Do not repeat what they already say. To add to one, reuse its kind and name: your `body` is appended to it as an addendum and its summary stays. If something it says is no longer true, write a new entry under a new name and put the old path in `supersedes`; use `extends` and `relates_to` for existing paths only.
- Never include passwords, tokens, keys or other secrets.
- Write in the language the user writes in.
- If nothing durable happened, return an empty `entries` list."#;

pub const OUTPUT_SCHEMA: &str = r#"{
  "type": "object",
  "properties": {
    "session": {
      "type": "object",
      "properties": {
        "summary": {"type": "string"},
        "overview": {"type": "string"},
        "body": {"type": "string"}
      },
      "required": ["summary", "overview", "body"]
    },
    "entries": {
      "type": "array",
      "items": {
        "type": "object",
        "properties": {
          "kind": {"type": "string", "enum": ["decision", "rule", "fact", "note"]},
          "name": {"type": "string"},
          "summary": {"type": "string"},
          "overview": {"type": "string"},
          "body": {"type": "string"},
          "tags": {"type": "array", "items": {"type": "string"}},
          "code_refs": {"type": "array", "items": {"type": "string"}},
          "supersedes": {"type": "array", "items": {"type": "string"}},
          "extends": {"type": "array", "items": {"type": "string"}},
          "relates_to": {"type": "array", "items": {"type": "string"}}
        },
        "required": ["kind", "name", "summary", "overview", "body"]
      }
    }
  },
  "required": ["session", "entries"]
}"#;

/// What the model returns.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Condensed {
    pub session: SessionRecord,
    #[serde(default)]
    pub entries: Vec<Draft>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SessionRecord {
    pub summary: String,
    #[serde(default)]
    pub overview: String,
    #[serde(default)]
    pub body: String,
}

/// An entry as the model proposes it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Draft {
    pub kind: String,
    pub name: String,
    pub summary: String,
    #[serde(default)]
    pub overview: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub code_refs: Vec<String>,
    #[serde(default)]
    pub supersedes: Vec<String>,
    #[serde(default)]
    pub extends: Vec<String>,
    #[serde(default)]
    pub relates_to: Vec<String>,
}

/// Result of a model call.
#[derive(Debug, Deserialize)]
struct ModelReply {
    #[serde(default)]
    is_error: bool,
    #[serde(default)]
    result: Option<String>,
    #[serde(default)]
    structured_output: Option<Condensed>,
    #[serde(default)]
    total_cost_usd: Option<f64>,
}

/// The new part of a transcript: the bytes up to the last complete line after `offset`.
pub fn new_part(transcript: &[u8], offset: usize) -> (&[u8], usize) {
    let offset = offset.min(transcript.len());
    let rest = &transcript[offset..];
    let end = rest.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    (&rest[..end], offset + end)
}

/// Turns transcript lines (JSON Lines as written by Claude Code) into readable messages. Only
/// the conversation is kept: user and assistant text, short tool calls and results. Thinking,
/// side chains and bookkeeping records are dropped.
pub fn conversation(part: &[u8]) -> Vec<String> {
    let mut messages = Vec::new();
    for line in part.split(|b| *b == b'\n') {
        let Ok(record) = serde_json::from_slice::<serde_json::Value>(line) else {
            continue;
        };
        let role = record["type"].as_str().unwrap_or_default();
        if !matches!(role, "user" | "assistant")
            || record["isSidechain"].as_bool() == Some(true)
            || record["isMeta"].as_bool() == Some(true)
        {
            continue;
        }
        let speaker = if role == "user" { "User" } else { "Assistant" };
        match &record["message"]["content"] {
            serde_json::Value::String(text) => push_text(&mut messages, speaker, text),
            serde_json::Value::Array(blocks) => {
                for block in blocks {
                    match block["type"].as_str().unwrap_or_default() {
                        "text" => push_text(
                            &mut messages,
                            speaker,
                            block["text"].as_str().unwrap_or_default(),
                        ),
                        "tool_use" => messages.push(format!(
                            "Tool {}: {}",
                            block["name"].as_str().unwrap_or("?"),
                            shorten(&tool_input(&block["input"]), TOOL_INPUT_CHARS)
                        )),
                        "tool_result" => {
                            let text = tool_result_text(&block["content"]);
                            if !text.trim().is_empty() {
                                messages.push(format!(
                                    "Result: {}",
                                    shorten(text.trim(), TOOL_RESULT_CHARS)
                                ));
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    messages
}

fn push_text(messages: &mut Vec<String>, speaker: &str, text: &str) {
    let text = strip_tags(text);
    let text = text.trim();
    if !text.is_empty() {
        messages.push(format!("{speaker}: {}", redact(text)));
    }
}

/// The most telling field of a tool call: its description, command, path or query.
fn tool_input(input: &serde_json::Value) -> String {
    for key in [
        "description",
        "command",
        "file_path",
        "path",
        "query",
        "pattern",
        "url",
    ] {
        if let Some(value) = input[key].as_str() {
            return redact(value);
        }
    }
    redact(&input.to_string())
}

fn tool_result_text(content: &serde_json::Value) -> String {
    let text = match content {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Array(blocks) => blocks
            .iter()
            .filter_map(|b| b["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    redact(&text)
}

/// Removes blocks the harness adds around user input, like `<system-reminder>…</system-reminder>`.
fn strip_tags(text: &str) -> String {
    const DROPPED: &[&str] = &[
        "system-reminder",
        "local-command-stdout",
        "local-command-caveat",
        "command-message",
        "command-args",
    ];
    let mut out = text.to_owned();
    for tag in DROPPED {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        while let Some(start) = out.find(&open) {
            let end = out[start..]
                .find(&close)
                .map_or(out.len(), |i| start + i + close.len());
            out.replace_range(start..end, "");
        }
    }
    out
}

/// Names whose assigned value is a secret, compared without `_` and `-` and in lowercase.
const SECRET_KEYS: &[&str] = &[
    "token",
    "password",
    "passwd",
    "secret",
    "apikey",
    "authorization",
    "credentials",
    "privatekey",
];
/// Authorization schemes whose following word is a credential.
const AUTH_SCHEMES: &[&str] = &["bearer", "basic"];
/// Shortest value with a known secret prefix that counts as a secret.
const MIN_PREFIXED_LEN: usize = 16;
/// Shortest value after a secret name or scheme that counts as a secret.
const MIN_ASSIGNED_LEN: usize = 8;
/// Values after a secret name without a digit count only from this length on, so that code
/// such as `token = config.token` stays readable.
const MIN_PLAIN_ASSIGNED_LEN: usize = 24;

fn is_value_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_-./+~".contains(c)
}

/// Splits text into runs of value characters and the text between them.
fn runs(text: &str) -> Vec<(bool, &str)> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut in_run = false;
    for (index, c) in text.char_indices() {
        let value = is_value_char(c);
        if value != in_run && index > start {
            pieces.push((in_run, &text[start..index]));
            start = index;
        }
        in_run = value;
    }
    if start < text.len() {
        pieces.push((in_run, &text[start..]));
    }
    // Trailing dots and dashes end a sentence or a flag rather than a value.
    let mut out = Vec::with_capacity(pieces.len());
    for (run, piece) in pieces {
        if run {
            let core = piece.trim_end_matches(['.', '-']);
            if !core.is_empty() {
                out.push((true, core));
            }
            if core.len() < piece.len() {
                out.push((false, &piece[core.len()..]));
            }
        } else {
            out.push((false, piece));
        }
    }
    out
}

fn normalized(word: &str) -> String {
    word.chars()
        .filter(|c| *c != '_' && *c != '-')
        .flat_map(char::to_lowercase)
        .collect()
}

fn has_secret_prefix(word: &str) -> bool {
    word.len() >= MIN_PREFIXED_LEN
        && SECRET_PREFIXES.iter().any(|prefix| {
            word.strip_prefix(prefix)
                .is_some_and(|rest| rest.chars().any(|c| c.is_ascii_digit()))
        })
}

/// What the word before a value says about it.
#[derive(Clone, Copy, PartialEq)]
enum Before {
    Nothing,
    /// A name like `password`, which needs `=` or `:` before its value.
    Key,
    /// A scheme like `Bearer`, followed by the credential after a space.
    Scheme,
}

/// Replaces values that look like secrets with a marker: words with a known token prefix,
/// values assigned to names like `token` or `password`, and credentials after `Bearer`.
pub fn redact(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut before = Before::Nothing;
    let mut gap = "";
    for (run, piece) in runs(text) {
        if !run {
            out.push_str(piece);
            gap = piece;
            continue;
        }
        let assigned = !gap.contains('\n')
            && match before {
                Before::Key => gap.contains('=') || gap.contains(':'),
                Before::Scheme => !gap.is_empty() && gap.chars().all(char::is_whitespace),
                Before::Nothing => false,
            };
        let word = normalized(piece);
        let scheme = AUTH_SCHEMES.contains(&word.as_str());
        let secret = has_secret_prefix(piece)
            || (assigned
                && !scheme
                && piece.len() >= MIN_ASSIGNED_LEN
                && (before == Before::Scheme
                    || piece.len() >= MIN_PLAIN_ASSIGNED_LEN
                    || piece.chars().any(|c| c.is_ascii_digit())));
        out.push_str(if secret { "[redacted]" } else { piece });
        before = if scheme {
            Before::Scheme
        } else if SECRET_KEYS.iter().any(|key| word.ends_with(key)) {
            Before::Key
        } else {
            Before::Nothing
        };
        gap = "";
    }
    out
}

fn shorten(text: &str, max: usize) -> String {
    let text = text.replace('\n', " ");
    if text.chars().count() <= max {
        return text;
    }
    let cut: String = text.chars().take(max).collect();
    format!("{cut} […]")
}

/// Cuts a new part of a transcript, which starts at byte `start`, at line boundaries into
/// chunks of at most `max_chars` of conversation each (a single longer message makes a chunk of
/// its own). Each chunk comes with the byte offset where it ends, so that progress can be
/// recorded after every chunk.
pub fn chunks(part: &[u8], start: usize, max_chars: usize) -> Vec<(Vec<String>, usize)> {
    let mut chunks = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut size = 0;
    let mut position = start;
    for line in part.split_inclusive(|b| *b == b'\n') {
        let messages = conversation(line);
        let added: usize = messages.iter().map(|m| m.chars().count() + 2).sum();
        if !current.is_empty() && size + added > max_chars {
            chunks.push((std::mem::take(&mut current), position));
            size = 0;
        }
        size += added;
        current.extend(messages);
        position += line.len();
    }
    match chunks.last_mut() {
        Some(last) if current.is_empty() => last.1 = position,
        _ => chunks.push((current, position)),
    }
    chunks
}

/// Joins messages into parts of at most `max_chars`, cutting only between messages.
pub fn split_parts(messages: &[String], max_chars: usize) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut size = 0;
    for message in messages {
        // A single huge message is cut down rather than sent whole.
        let message = shorten_keep_lines(message, max_chars);
        let length = message.chars().count();
        if !current.is_empty() && size + length + 2 > max_chars {
            parts.push(std::mem::take(&mut current));
            size = 0;
        }
        if !current.is_empty() {
            current.push_str("\n\n");
            size += 2;
        }
        current.push_str(&message);
        size += length;
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

fn shorten_keep_lines(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        None => text.to_owned(),
        Some((end, _)) => format!("{} […]", &text[..end]),
    }
}

/// Path of the record of a session: `<project>/sessions/<date>-<first 8 characters of the id>`.
pub fn session_path(session: &PendingSession) -> String {
    let short: String = session
        .id
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(8)
        .collect::<String>()
        .to_lowercase();
    format!(
        "{}/sessions/{}-{short}",
        session.project,
        session.started_at.format("%Y-%m-%d")
    )
}

/// Turns any name into a valid path segment: lowercase letters, digits and hyphens.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars().flat_map(char::to_lowercase) {
        let c = match c {
            'ä' => "ae".to_owned(),
            'ö' => "oe".to_owned(),
            'ü' => "ue".to_owned(),
            'ß' => "ss".to_owned(),
            c if c.is_ascii_alphanumeric() => c.to_string(),
            _ => "-".to_owned(),
        };
        out.push_str(&c);
    }
    let parts: Vec<&str> = out.split('-').filter(|p| !p.is_empty()).collect();
    let slug = parts.join("-");
    let slug: String = slug.chars().take(60).collect();
    slug.trim_end_matches('-').to_owned()
}

fn folder(kind: Kind) -> &'static str {
    match kind {
        Kind::Decision => "decisions",
        Kind::Rule => "rules",
        Kind::Fact => "facts",
        _ => "notes",
    }
}

/// Requests to save, in order: the session record first, then the entries.
#[derive(Debug, Default)]
pub struct Plan {
    pub requests: Vec<RememberRequest>,
    /// Things the client dropped or changed, for the user to see.
    pub warnings: Vec<String>,
}

/// Checks the model's proposal and turns it into requests. Relations may only point at
/// existing entries or at entries earlier in the same proposal; everything else is dropped with
/// a warning. Every entry is marked as derived from the session record.
pub fn plan(
    project: &str,
    record_path: &str,
    condensed: Condensed,
    existing: &[EntrySummary],
) -> Plan {
    let mut plan = Plan::default();
    let mut known: HashSet<String> = existing.iter().map(|e| e.path.clone()).collect();
    known.insert(record_path.to_owned());

    let record = condensed.session;
    plan.requests.push(RememberRequest {
        path: record_path.to_owned(),
        kind: Kind::Session,
        summary: redact(non_empty(&record.summary, "Session")),
        overview: Some(redact(&record.overview)).filter(|o| !o.trim().is_empty()),
        body: Some(redact(&record.body)),
        tags: vec!["session".into()],
        valid_until: None,
        extra: None,
        code_refs: Vec::new(),
        relations: Vec::new(),
    });

    let mut seen = HashSet::new();
    for draft in condensed.entries {
        let kind = match draft.kind.parse::<Kind>() {
            Ok(kind @ (Kind::Decision | Kind::Rule | Kind::Fact | Kind::Note)) => kind,
            _ => {
                plan.warnings
                    .push(format!("dropped `{}`: kind `{}`", draft.name, draft.kind));
                continue;
            }
        };
        let name = slug(&draft.name);
        if validate_segment(&name).is_err() || draft.summary.trim().is_empty() {
            plan.warnings.push(format!(
                "dropped `{}`: no usable name or summary",
                draft.name
            ));
            continue;
        }
        let path = format!("{project}/{}/{name}", folder(kind));
        if !seen.insert(path.clone()) {
            plan.warnings
                .push(format!("dropped `{path}`: proposed twice"));
            continue;
        }

        let mut relations = vec![RelationRequest {
            kind: RelationKind::DerivedFrom,
            path: record_path.to_owned(),
        }];
        for (relation, targets) in [
            (RelationKind::Supersedes, &draft.supersedes),
            (RelationKind::Extends, &draft.extends),
            (RelationKind::RelatesTo, &draft.relates_to),
        ] {
            for target in targets {
                let target = target.trim().trim_matches('`');
                if target == path {
                    continue;
                }
                if known.contains(target) {
                    relations.push(RelationRequest {
                        kind: relation,
                        path: target.to_owned(),
                    });
                } else {
                    plan.warnings.push(format!(
                        "`{path}`: dropped {relation} `{target}`, no such entry"
                    ));
                }
            }
        }
        known.insert(path.clone());
        plan.requests.push(RememberRequest {
            path,
            kind,
            summary: redact(draft.summary.trim()),
            overview: Some(redact(&draft.overview)).filter(|o| !o.trim().is_empty()),
            body: Some(redact(&draft.body)),
            tags: draft.tags,
            valid_until: None,
            extra: None,
            code_refs: draft.code_refs,
            relations,
        });
    }
    plan
}

fn non_empty<'a>(text: &'a str, fallback: &'a str) -> &'a str {
    if text.trim().is_empty() {
        fallback
    } else {
        text.trim()
    }
}

/// The message sent to the model: project, existing entries, the previous record and the part.
pub fn model_input(
    project: &str,
    existing: &[EntrySummary],
    previous_record: Option<&str>,
    part: &str,
    part_number: usize,
    parts: usize,
) -> String {
    let mut input = format!("Project: {project}\n\n## Existing entries\n\n");
    if existing.is_empty() {
        input.push_str("(none)\n");
    }
    for entry in existing {
        input.push_str(&format!(
            "- `{}` ({}): {}\n",
            entry.path, entry.kind, entry.summary
        ));
    }
    if let Some(previous) = previous_record {
        input.push_str(&format!(
            "\n## Previous record of this session\n\n{previous}\n"
        ));
    }
    if parts > 1 {
        input.push_str(&format!(
            "\n## Transcript, part {part_number} of {parts}\n\n"
        ));
    } else {
        input.push_str("\n## Transcript\n\n");
    }
    input.push_str(part);
    input
}

/// Joins a draft for a path that already exists with the stored entry, so that nothing the
/// entry holds is lost. Entries this session wrote itself are replaced, keeping their metadata;
/// any other entry keeps its summary and text and gets the draft's text as a dated addendum.
pub fn merge_into_existing(
    existing: &Entry,
    mut draft: RememberRequest,
    record_path: &str,
    today: &str,
) -> RememberRequest {
    let from_this_session = existing.relations.iter().any(|relation| {
        relation.outgoing
            && relation.kind == RelationKind::DerivedFrom
            && relation.path == record_path
    });
    for tag in &existing.tags {
        if !draft.tags.contains(tag) {
            draft.tags.push(tag.clone());
        }
    }
    for code_ref in &existing.code_refs {
        if !draft.code_refs.contains(code_ref) {
            draft.code_refs.push(code_ref.clone());
        }
    }
    draft.valid_until = draft.valid_until.or(existing.valid_until);
    if draft.extra.is_none() && !existing.extra.as_object().is_some_and(|o| o.is_empty()) {
        draft.extra = Some(existing.extra.clone());
    }
    if from_this_session {
        return draft;
    }
    let addendum = draft.body.take().unwrap_or_default();
    let mut body = existing.body.trim_end().to_owned();
    if !addendum.trim().is_empty() && !body.contains(addendum.trim()) {
        body.push_str(&format!("\n\n## Addendum {today}\n\n{}", addendum.trim()));
    }
    draft.summary = existing.summary.clone();
    draft.overview = existing.overview.clone();
    draft.body = Some(body);
    draft
}

/// How the model is called.
#[derive(Debug, Clone)]
pub struct Model {
    /// The `claude` executable.
    pub program: String,
    /// Model name or alias, like `haiku`.
    pub name: String,
}

impl Model {
    /// Runs one non-interactive call without tools, MCP servers, hooks or a saved session.
    /// Returns the proposal and the reported cost in US dollars.
    pub fn condense(&self, input: &str) -> anyhow::Result<(Condensed, Option<f64>)> {
        let mut child = Command::new(&self.program)
            .args([
                "-p",
                "--model",
                &self.name,
                "--tools",
                "",
                "--strict-mcp-config",
                "--no-session-persistence",
                "--settings",
                r#"{"disableAllHooks": true}"#,
                "--output-format",
                "json",
                "--system-prompt",
                SYSTEM_PROMPT,
                "--json-schema",
                OUTPUT_SCHEMA,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("cannot start `{}`", self.program))?;
        let mut stdin = child.stdin.take().context("no stdin for the model")?;
        let input = input.to_owned();
        let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
        let output = child.wait_with_output()?;
        writer
            .join()
            .map_err(|_| anyhow::anyhow!("writing to the model failed"))??;
        if !output.status.success() && output.stdout.is_empty() {
            bail!(
                "`{}` failed: {}",
                self.program,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        parse_reply(&output.stdout)
    }
}

fn parse_reply(stdout: &[u8]) -> anyhow::Result<(Condensed, Option<f64>)> {
    let reply: ModelReply =
        serde_json::from_slice(stdout).context("the model returned no readable reply")?;
    if reply.is_error {
        bail!(
            "the model reported an error: {}",
            reply.result.unwrap_or_default()
        );
    }
    let condensed = match reply.structured_output {
        Some(condensed) => condensed,
        None => serde_json::from_str(reply.result.as_deref().unwrap_or_default())
            .context("the model reply does not match the schema")?,
    };
    Ok((condensed, reply.total_cost_usd))
}

#[cfg(test)]
mod tests {
    #[test]
    fn chunks_end_on_line_boundaries_and_cover_the_part() {
        let line =
            |text: &str| format!("{{\"type\":\"user\",\"message\":{{\"content\":\"{text}\"}}}}\n");
        let transcript = [
            line(&"a".repeat(40)),
            line(&"b".repeat(40)),
            "{\"type\":\"system\"}\n".to_owned(),
            line(&"c".repeat(40)),
            "{\"type\":\"system\"}\n".to_owned(),
        ]
        .concat();
        let bytes = transcript.as_bytes();
        let found = chunks(bytes, 100, 100);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0].0.len(), 2);
        assert_eq!(found[1].0.len(), 1);
        let first_end = 100 + line(&"a".repeat(40)).len() * 2 + "{\"type\":\"system\"}\n".len();
        assert_eq!(found[0].1, first_end);
        assert_eq!(
            found[1].1,
            100 + bytes.len(),
            "the last chunk reaches the end"
        );
        assert_eq!(chunks(b"", 7, 100), [(Vec::<String>::new(), 7)]);
    }

    fn stored_entry(relations: Vec<agent_memory_core::Relation>) -> Entry {
        serde_json::from_value(serde_json::json!({
            "id": "0192d4c2-0000-7000-8000-000000000000",
            "project": "app",
            "path": "app/facts/port",
            "kind": "fact",
            "summary": "The service listens on port 4711",
            "overview": "Written by hand.",
            "body": "Original details: port 4711, behind the proxy.",
            "tags": ["keep"],
            "valid_until": "2030-01-01T00:00:00Z",
            "extra": {"source": "odin"},
            "code_refs": ["src/a.rs"],
            "author": "odin",
            "version": 1,
            "created_at": "2026-12-01T00:00:00Z",
            "updated_at": "2026-12-01T00:00:00Z",
            "relations": relations,
        }))
        .unwrap()
    }

    fn port_draft(body: &str) -> RememberRequest {
        RememberRequest {
            path: "app/facts/port".into(),
            kind: Kind::Fact,
            summary: "Port".into(),
            overview: None,
            body: Some(body.into()),
            tags: vec!["condensed".into()],
            valid_until: None,
            extra: None,
            code_refs: vec![],
            relations: vec![],
        }
    }

    #[test]
    fn a_draft_adds_to_an_entry_written_elsewhere() {
        let merged = merge_into_existing(
            &stored_entry(vec![]),
            port_draft("The port is also open for health checks."),
            "app/sessions/2026-12-03-abc",
            "2026-12-03",
        );
        assert_eq!(merged.summary, "The service listens on port 4711");
        assert_eq!(merged.overview.as_deref(), Some("Written by hand."));
        let body = merged.body.unwrap();
        assert!(body.starts_with("Original details: port 4711"), "{body}");
        assert!(
            body.ends_with("## Addendum 2026-12-03\n\nThe port is also open for health checks.")
        );
        assert_eq!(merged.tags, ["condensed", "keep"]);
        assert_eq!(merged.code_refs, ["src/a.rs"]);
        assert_eq!(
            merged.valid_until.unwrap().to_rfc3339(),
            "2030-01-01T00:00:00+00:00"
        );
        assert_eq!(merged.extra.unwrap()["source"], "odin");
    }

    #[test]
    fn a_draft_replaces_what_this_session_wrote() {
        let record = "app/sessions/2026-12-03-abc";
        let ours = stored_entry(vec![agent_memory_core::Relation {
            kind: RelationKind::DerivedFrom,
            outgoing: true,
            path: record.into(),
            summary: "Session".into(),
        }]);
        let merged = merge_into_existing(&ours, port_draft("Refined text."), record, "2026-12-03");
        assert_eq!(merged.summary, "Port");
        assert_eq!(merged.body.as_deref(), Some("Refined text."));
        assert_eq!(merged.code_refs, ["src/a.rs"]);
        assert!(merged.valid_until.is_some());
    }

    use chrono::Utc;
    use serde_json::json;

    use super::*;

    fn line(value: serde_json::Value) -> String {
        format!("{value}\n")
    }

    fn transcript() -> String {
        [
            line(
                json!({"type": "user", "message": {"role": "user", "content":
                "<system-reminder>ignore me</system-reminder>Use Postgres, not MySQL."}}),
            ),
            line(json!({"type": "assistant", "message": {"content": [
                {"type": "thinking", "thinking": "secret thoughts"},
                {"type": "text", "text": "Agreed, pgvector settles it."},
                {"type": "tool_use", "name": "Bash",
                 "input": {"command": "curl -H 'Authorization: Bearer abcdefghijklmnopqrstuvwx' x",
                           "description": "Check the server"}}
            ]}})),
            line(json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "content": "x".repeat(1000)}
            ]}})),
            line(json!({"type": "assistant", "isSidechain": true,
                        "message": {"content": "from a subagent"}})),
            line(json!({"type": "api-request-blob", "content": "huge"})),
        ]
        .concat()
    }

    #[test]
    fn conversation_keeps_only_what_was_said() {
        let messages = conversation(transcript().as_bytes());
        assert_eq!(messages[0], "User: Use Postgres, not MySQL.");
        assert_eq!(messages[1], "Assistant: Agreed, pgvector settles it.");
        assert_eq!(messages[2], "Tool Bash: Check the server");
        assert!(messages[3].starts_with("Result: xxx"));
        assert!(messages[3].len() < TOOL_RESULT_CHARS + 20);
        assert_eq!(messages.len(), 4);
    }

    #[test]
    fn new_part_stops_at_the_last_complete_line() {
        let text = "a\nb\npartial";
        let (part, end) = new_part(text.as_bytes(), 0);
        assert_eq!(part, b"a\nb\n");
        assert_eq!(end, 4);
        let (part, end) = new_part(text.as_bytes(), 2);
        assert_eq!(part, b"b\n");
        assert_eq!(end, 4);
        let (part, end) = new_part(text.as_bytes(), 99);
        assert!(part.is_empty());
        assert_eq!(end, text.len());
    }

    #[test]
    fn secrets_are_redacted() {
        assert_eq!(
            redact("token am_0123456789abcdef0123 and Bearer abcdefghijklmnopqrstuvwx."),
            "token [redacted] and Bearer [redacted]."
        );
        assert_eq!(redact("am_short stays"), "am_short stays");
        assert_eq!(redact("commit 871d0481abc"), "commit 871d0481abc");
    }

    #[test]
    fn secrets_inside_words_are_redacted() {
        let token = "am_0123456789abcdef0123456789";
        let npm = "npm_0000aaaa1111bbbb2222";
        for (text, expected) in [
            (
                format!("export AGENT_MEMORY_TOKEN={token}"),
                "export AGENT_MEMORY_TOKEN=[redacted]".to_owned(),
            ),
            (
                format!("export AGENT_MEMORY_TOKEN=\"{token}\""),
                "export AGENT_MEMORY_TOKEN=\"[redacted]\"".to_owned(),
            ),
            (
                format!("NPM_TOKEN={npm}"),
                "NPM_TOKEN=[redacted]".to_owned(),
            ),
            (
                format!(r#"{{"token":"{token}"}}"#),
                r#"{"token":"[redacted]"}"#.to_owned(),
            ),
            (
                format!("token=\"{token}\""),
                "token=\"[redacted]\"".to_owned(),
            ),
            (
                format!("https://mem/x?token={token}&a=1"),
                "https://mem/x?token=[redacted]&a=1".to_owned(),
            ),
            (format!("--token={token}"), "--token=[redacted]".to_owned()),
            (
                format!("npm publish --//registry.example.org/:_authToken={npm}"),
                "npm publish --//registry.example.org/:_authToken=[redacted]".to_owned(),
            ),
            (
                "Authorization:Bearer abcdefghijklmnopqrstuvwxyz".to_owned(),
                "Authorization:Bearer [redacted]".to_owned(),
            ),
            (
                format!("Authorization: token {token}"),
                "Authorization: token [redacted]".to_owned(),
            ),
            (
                r#"{"password": "example1example1"}"#.to_owned(),
                r#"{"password": "[redacted]"}"#.to_owned(),
            ),
            (
                "api_key: 0000ffff1111eeee".to_owned(),
                "api_key: [redacted]".to_owned(),
            ),
        ] {
            assert_eq!(redact(&text), expected, "{text}");
        }
    }

    #[test]
    fn ordinary_code_and_prose_stay() {
        for text in [
            "fn am_condense_session_handler_name() {}",
            "let token = config.token.clone();",
            "The token was refreshed.",
            "password: true",
            "Bearer tokens expire.",
            "see sk-learn docs",
        ] {
            assert_eq!(redact(text), text);
        }
    }

    #[test]
    fn parts_respect_the_limit_and_message_borders() {
        let messages: Vec<String> = (0..10)
            .map(|i| format!("m{i} {}", "x".repeat(40)))
            .collect();
        let parts = split_parts(&messages, 100);
        assert!(parts.len() > 1);
        assert!(parts.iter().all(|p| p.len() <= 100 + 4));
        assert_eq!(parts.join("\n\n"), messages.join("\n\n"));

        // The limit counts characters, not bytes.
        let umlauts = vec!["ä".repeat(60), "ö".repeat(30)];
        assert_eq!(split_parts(&umlauts, 100).len(), 1);
        assert_eq!(shorten_keep_lines(&"ü".repeat(10), 4), "üüüü […]");
    }

    #[test]
    fn slugs_are_valid_segments() {
        assert_eq!(slug("Größe der Batches!"), "groesse-der-batches");
        assert_eq!(slug("  --DB   choice-- "), "db-choice");
        assert!(validate_segment(&slug("Nächster Schritt: Ünïcode")).is_ok());
    }

    fn existing() -> Vec<EntrySummary> {
        vec![EntrySummary {
            path: "app/decisions/db".into(),
            kind: Kind::Decision,
            summary: "Use MySQL".into(),
            updated_at: Utc::now(),
        }]
    }

    fn draft(kind: &str, name: &str) -> Draft {
        Draft {
            kind: kind.into(),
            name: name.into(),
            summary: format!("About {name}"),
            overview: String::new(),
            body: "Because.".into(),
            tags: vec![],
            code_refs: vec![],
            supersedes: vec![],
            extends: vec![],
            relates_to: vec![],
        }
    }

    #[test]
    fn plan_checks_kinds_names_and_relations() {
        let mut postgres = draft("decision", "DB Postgres");
        postgres.supersedes = vec!["app/decisions/db".into(), "app/decisions/nothing".into()];
        let mut port = draft("fact", "port");
        port.relates_to = vec!["app/decisions/db-postgres".into()];
        let condensed = Condensed {
            session: SessionRecord {
                summary: "Chose the database".into(),
                overview: String::new(),
                body: "Done.".into(),
            },
            entries: vec![
                postgres,
                port,
                draft("state", "x"),
                draft("decision", "db-postgres"),
                draft("note", "!!!"),
            ],
        };
        let plan = plan("app", "app/sessions/2026-12-02-abc", condensed, &existing());
        let paths: Vec<&str> = plan.requests.iter().map(|r| r.path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "app/sessions/2026-12-02-abc",
                "app/decisions/db-postgres",
                "app/facts/port"
            ]
        );
        assert_eq!(plan.requests[0].kind, Kind::Session);
        assert!(plan.requests[0].overview.is_none());

        let relations = &plan.requests[1].relations;
        assert_eq!(relations[0].kind, RelationKind::DerivedFrom);
        assert_eq!(relations[1].kind, RelationKind::Supersedes);
        assert_eq!(relations[1].path, "app/decisions/db");
        assert_eq!(relations.len(), 2);
        // An entry earlier in the same proposal is a valid target.
        assert_eq!(
            plan.requests[2].relations[1].path,
            "app/decisions/db-postgres"
        );
        assert_eq!(plan.warnings.len(), 4, "{:?}", plan.warnings);
    }

    #[test]
    fn session_path_uses_date_and_short_id() {
        let session = PendingSession {
            id: "D3DB3E22-43bb-4b2f".into(),
            project: "app".into(),
            agent: "claude".into(),
            transcript_path: None,
            started_at: chrono::DateTime::parse_from_rfc3339("2026-12-02T21:00:00Z")
                .unwrap()
                .to_utc(),
            ended_at: None,
            condensed_at: None,
            condensed_bytes: 0,
        };
        assert_eq!(session_path(&session), "app/sessions/2026-12-02-d3db3e22");
    }

    #[test]
    fn replies_are_read_from_structured_output_or_result() {
        let structured = json!({"is_error": false, "total_cost_usd": 0.01,
            "structured_output": {"session": {"summary": "s"}, "entries": []}});
        let (condensed, cost) = parse_reply(structured.to_string().as_bytes()).unwrap();
        assert_eq!(condensed.session.summary, "s");
        assert_eq!(cost, Some(0.01));

        let text = json!({"result": "{\"session\": {\"summary\": \"t\"}, \"entries\": []}"});
        assert_eq!(
            parse_reply(text.to_string().as_bytes())
                .unwrap()
                .0
                .session
                .summary,
            "t"
        );

        let error = json!({"is_error": true, "result": "rate limited"});
        assert!(parse_reply(error.to_string().as_bytes()).is_err());
    }

    #[test]
    fn input_lists_existing_entries_and_the_previous_record() {
        let input = model_input("app", &existing(), Some("Earlier work"), "User: hi", 2, 3);
        assert!(input.contains("- `app/decisions/db` (decision): Use MySQL"));
        assert!(input.contains("Earlier work"));
        assert!(input.contains("part 2 of 3"));
        assert!(input.ends_with("User: hi"));
    }
}
