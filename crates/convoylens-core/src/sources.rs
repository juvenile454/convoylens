//! Search locations and store status reported per adapter.
//!
//! These types travel from the adapters through the collection snapshot to the Sources view and
//! the doctor report. Paths are structured ([`PathRef`]): inside the scanned home they are kept
//! home-relative; outside the home they are shown in full only locally (Sources view) and
//! replaced by an origin label in every shareable output (doctor, warnings, CLI JSON).

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::path::{Component, Path, PathBuf};

/// What a location holds; decides how it is scanned, watched and protected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// An agent's home directory (e.g. `~/.claude`, `CODEX_HOME`).
    AgentRoot,
    /// A data directory (e.g. OpenCode's data dir, Gemini's `tmp`, an Antigravity base).
    DataRoot,
    /// A directory holding SQLite databases (e.g. `CODEX_SQLITE_HOME`).
    SqliteDir,
    /// A single SQLite database file (e.g. `OPENCODE_DB`).
    SqliteFile,
    /// A single analytics log file (e.g. `AIDER_ANALYTICS_LOG`).
    AnalyticsFile,
    /// An editor's `User` directory (`…/<Product>/User` with `globalStorage`/`workspaceStorage`).
    EditorUserRoot,
}

impl Role {
    /// `true` for single-file locations.
    pub const fn is_file(self) -> bool {
        matches!(self, Self::SqliteFile | Self::AnalyticsFile)
    }
}

/// Where a location candidate came from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "name", rename_all = "snake_case")]
pub enum Origin {
    Default,
    PlatformDefault,
    /// An allowlisted environment variable (name only).
    Env(Cow<'static, str>),
    Custom,
}

impl Origin {
    /// Origin from an allowlisted environment variable.
    pub const fn env(name: &'static str) -> Self {
        Self::Env(Cow::Borrowed(name))
    }

    /// Label used in shareable output instead of a path outside the home.
    pub fn outside_home_label(&self) -> String {
        match self {
            Self::Default => "<outside home: default>".to_string(),
            Self::PlatformDefault => "<outside home: platform>".to_string(),
            Self::Env(name) => format!("<outside home: {name}>"),
            Self::Custom => "<outside home: custom>".to_string(),
        }
    }
}

/// A path relative to the scanned home, or an absolute path outside it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PathRef {
    /// Inside the scanned home; `rel` uses `/` separators (empty for the home itself).
    Home { rel: String },
    /// Outside the scanned home (full path, for local display only).
    External { path: String },
}

impl PathRef {
    /// Classify `path` against the scanned `home` (lexical, plus the shared comparison forms so
    /// symlinked or differently cased homes are recognized).
    pub fn new(path: &Path, home: &Path) -> Self {
        if let Some(rel) = rel_under(path, home) {
            return Self::Home { rel };
        }
        if let (Some(p), Some(h)) = (
            crate::paths::compare_forms(path),
            crate::paths::compare_forms(home),
        ) && let Some(rel) =
            rel_under(&p.lexical, &h.lexical).or_else(|| rel_under(&p.resolved, &h.resolved))
        {
            return Self::Home { rel };
        }
        Self::External {
            path: path.to_string_lossy().into_owned(),
        }
    }

    /// Classify `path` against `home` **lexically only** (no file system access). Used for
    /// locations that are refused before any file system access (network paths and
    /// non-normalized values from variables or custom locations).
    pub fn lexical(path: &Path, home: &Path) -> Self {
        match rel_under(path, home) {
            Some(rel) => Self::Home { rel },
            None => Self::External {
                path: path.to_string_lossy().into_owned(),
            },
        }
    }

    /// Local display: `~/rel` or the full external path (Sources view only).
    pub fn display_local(&self) -> String {
        match self {
            Self::Home { rel } if rel.is_empty() => "~".to_string(),
            Self::Home { rel } => format!("~/{rel}"),
            Self::External { path } => path.clone(),
        }
    }

    /// Shareable display: `~/rel`, or the origin label for external paths.
    pub fn display_shared(&self, origin: &Origin) -> String {
        match self {
            Self::External { .. } => origin.outside_home_label(),
            home => home.display_local(),
        }
    }

    pub fn is_external(&self) -> bool {
        matches!(self, Self::External { .. })
    }
}

fn rel_under(path: &Path, home: &Path) -> Option<String> {
    let rest = path.strip_prefix(home).ok()?;
    let mut parts = Vec::new();
    for c in rest.components() {
        match c {
            Component::Normal(n) => parts.push(n.to_string_lossy().into_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// Whether a search location exists.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LocationStatus {
    Exists,
    Missing,
    /// Not scanned (e.g. network path, wrong file type); `reason` never contains a path.
    Rejected {
        reason: String,
    },
}

/// One search location of an adapter, for the Sources view and the doctor report.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LocationReport {
    pub path: PathRef,
    pub origin: Origin,
    pub role: Role,
    pub status: LocationStatus,
}

/// Result of reading one store (database, log directory, session folder).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoreStatus {
    /// Format recognized and sessions read.
    Recognized { format: String },
    /// Format recognized, but the store holds no sessions.
    RecognizedEmpty { format: String },
    /// A store exists but its format is not supported; sessions from it are not shown.
    UnknownFormat { expected: String },
    /// The store could not be read (I/O, locked, corrupt); `detail` never contains a path.
    Unreadable { detail: String },
    /// The store was refused by the admission rules; `reason` never contains a path.
    Rejected { reason: String },
}

impl StoreStatus {
    /// `true` when the store's format is supported (with or without sessions).
    pub fn is_recognized(&self) -> bool {
        matches!(self, Self::Recognized { .. } | Self::RecognizedEmpty { .. })
    }
}

/// One store an adapter found, with its status.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StoreReport {
    pub path: PathRef,
    pub origin: Origin,
    pub status: StoreStatus,
    /// Optional short note (e.g. "stale pre-migration copy"); never a path.
    #[serde(default)]
    pub note: Option<String>,
}

impl StoreReport {
    pub fn new(path: &Path, home: &Path, origin: Origin, status: StoreStatus) -> Self {
        Self {
            path: PathRef::new(path, home),
            origin,
            status,
            note: None,
        }
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }
}

/// An external location prefix and the label that replaces it in shareable output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalRoot {
    pub path: PathBuf,
    pub label: String,
}

fn is_path_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.')
}

fn is_separator(c: char) -> bool {
    c == '/' || c == '\\'
}

/// `true` if `path` equals `base` or lies lexically inside it (absolute, `.`/`..` normalized
/// lexically; symlinks are NOT resolved). This is the position under which adapters print the
/// path, so it decides whether a location is "external" for redaction.
pub fn lexically_under(path: &Path, base: &Path) -> bool {
    match (
        crate::paths::lexical_form(path),
        crate::paths::lexical_form(base),
    ) {
        (Some(p), Some(b)) => p.starts_with(&b),
        _ => false,
    }
}

/// Replace every occurrence of an external root (at path boundaries, `/` ≡ `\`) with its
/// label. Longer roots are replaced first so nested roots never leave fragments.
pub fn redact_external_roots(text: &str, roots: &[ExternalRoot]) -> String {
    Redactor::new(None, roots).text(text)
}

/// One redaction template: a path prefix (as characters) and its replacement label.
#[derive(Debug, Clone)]
struct Template {
    needle: Vec<char>,
    label: String,
    /// Home templates win over external ones with the same needle.
    is_home: bool,
}

/// Two characters match when equal, when both are path separators (`/` ≡ `\` on every
/// platform), or — on Windows only — when they are equal ignoring ASCII case.
fn chars_match(text: char, needle: char) -> bool {
    text == needle
        || (is_separator(text) && is_separator(needle))
        || (cfg!(windows) && text.eq_ignore_ascii_case(&needle))
}

fn normalized_key(needle: &[char]) -> String {
    needle
        .iter()
        .map(|c| {
            if is_separator(*c) {
                '/'
            } else if cfg!(windows) {
                c.to_ascii_lowercase()
            } else {
                *c
            }
        })
        .collect()
}

/// Redaction for every shareable channel (doctor, warnings, CLI JSON): the
/// scanned home (and its resolved alias) becomes `~`, every location root outside the home
/// (and its aliases) becomes its origin label.
///
/// One pass over the text: at every path boundary the longest matching template wins, so an
/// external root that is an ancestor of the home (`/x` with home `/x/alice`) never swallows
/// the home's boundary. Matching treats `/` and `\` alike on every platform and ignores ASCII
/// case on Windows, so no per-variant copies are needed.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    templates: Vec<Template>,
}

impl Redactor {
    pub fn new(home: Option<&Path>, external: &[ExternalRoot]) -> Self {
        let mut templates: Vec<Template> = Vec::new();
        let mut push = |path: &Path, label: &str, is_home: bool| {
            let raw = path.to_string_lossy();
            let trimmed = raw.trim_end_matches(is_separator);
            // Never redact a bare root or a separator-free name (would mangle unrelated text).
            if !trimmed.contains(is_separator) || trimmed.chars().all(is_separator) {
                return;
            }
            templates.push(Template {
                needle: trimmed.chars().collect(),
                label: label.to_string(),
                is_home,
            });
        };
        if let Some(home) = home {
            push(home, "~", true);
            if let Some(forms) = crate::paths::compare_forms(home) {
                push(&forms.resolved, "~", true);
            }
        }
        for root in external {
            push(&root.path, &root.label, false);
        }
        templates.sort_by(|a, b| {
            b.needle
                .len()
                .cmp(&a.needle.len())
                .then_with(|| b.is_home.cmp(&a.is_home))
                .then_with(|| a.needle.cmp(&b.needle))
                .then_with(|| a.label.cmp(&b.label))
        });
        templates.dedup_by(|a, b| normalized_key(&a.needle) == normalized_key(&b.needle));
        Self { templates }
    }

    /// Redact one text.
    pub fn text(&self, text: &str) -> String {
        if self.templates.is_empty() {
            return text.to_string();
        }
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::with_capacity(text.len());
        let mut i = 0usize;
        'scan: while i < chars.len() {
            let boundary_before = i == 0 || !is_path_name_char(chars[i - 1]);
            if boundary_before {
                for t in &self.templates {
                    let n = t.needle.len();
                    if i + n > chars.len()
                        || !chars[i..i + n]
                            .iter()
                            .zip(&t.needle)
                            .all(|(c, d)| chars_match(*c, *d))
                    {
                        continue;
                    }
                    if chars.get(i + n).is_none_or(|c| !is_path_name_char(*c)) {
                        out.push_str(&t.label);
                        i += n;
                        continue 'scan;
                    }
                }
            }
            out.push(chars[i]);
            i += 1;
        }
        out
    }

    /// Redact every string inside a JSON value (object keys are field names and stay as-is).
    pub fn json(&self, value: serde_json::Value) -> serde_json::Value {
        use serde_json::Value;
        match value {
            Value::String(s) => Value::String(self.text(&s)),
            Value::Array(items) => Value::Array(items.into_iter().map(|v| self.json(v)).collect()),
            Value::Object(map) => {
                Value::Object(map.into_iter().map(|(k, v)| (k, self.json(v))).collect())
            }
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_refs_are_home_relative_or_external() {
        let home = Path::new("/h/u");
        assert_eq!(
            PathRef::new(Path::new("/h/u/.claude/projects"), home),
            PathRef::Home {
                rel: ".claude/projects".into()
            }
        );
        let ext = PathRef::new(Path::new("/data/codex"), home);
        assert!(ext.is_external());
        assert_eq!(ext.display_local(), "/data/codex");
        assert_eq!(
            ext.display_shared(&Origin::env("CODEX_HOME")),
            "<outside home: CODEX_HOME>"
        );
        assert_eq!(PathRef::new(home, home).display_local(), "~");
    }

    #[test]
    fn external_roots_are_redacted_at_boundaries_only() {
        let roots = vec![
            ExternalRoot {
                path: PathBuf::from("/data/codex"),
                label: "<outside home: CODEX_HOME>".into(),
            },
            ExternalRoot {
                path: PathBuf::from("/data/codex/nested"),
                label: "<outside home: custom>".into(),
            },
        ];
        let text = "a /data/codex/sessions/x.jsonl b /data/codex-other c /data/codex/nested/y";
        assert_eq!(
            redact_external_roots(text, &roots),
            "a <outside home: CODEX_HOME>/sessions/x.jsonl b /data/codex-other c <outside home: custom>/y"
        );
        let win = vec![ExternalRoot {
            path: PathBuf::from(r"D:\Data\Codex"),
            label: "<outside home: CODEX_HOME>".into(),
        }];
        assert_eq!(
            redact_external_roots(r"open D:\Data\Codex\state_5.sqlite and D:/Data/Codex", &win),
            r"open <outside home: CODEX_HOME>\state_5.sqlite and <outside home: CODEX_HOME>"
        );
    }

    #[test]
    fn redactor_handles_home_and_ancestor_roots_longest_first() {
        let home = Path::new("/home/alice");
        let ext = vec![ExternalRoot {
            path: PathBuf::from("/home"),
            label: "<outside home: custom>".into(),
        }];
        let r = Redactor::new(Some(home), &ext);
        assert_eq!(r.text("/home/alice/.claude x"), "~/.claude x");
        assert_eq!(r.text("/home/bob/y"), "<outside home: custom>/bob/y");
        assert_eq!(r.text("/home/alice2"), "<outside home: custom>/alice2");
        let v = serde_json::json!({"path": "/home/alice/a", "n": 1, "l": ["/home/x"]});
        assert_eq!(
            r.json(v),
            serde_json::json!({"path": "~/a", "n": 1, "l": ["<outside home: custom>/x"]})
        );
        assert_eq!(
            Redactor::new(Some(Path::new("/")), &[]).text("/a/b"),
            "/a/b"
        );
    }

    /// An external root that is an ancestor of the home must not swallow the
    /// home boundary (one redactor, longest template first, one pass).
    #[test]
    fn external_ancestor_of_home_keeps_home_boundary() {
        let r = Redactor::new(
            Some(Path::new("/x/alice")),
            &[ExternalRoot {
                path: PathBuf::from("/x"),
                label: "<outside home: custom>".into(),
            }],
        );
        assert_eq!(r.text("/x/alice/.claude/a.jsonl"), "~/.claude/a.jsonl");
        assert_eq!(
            r.text("/x/bob/a.jsonl"),
            "<outside home: custom>/bob/a.jsonl"
        );
        assert_eq!(r.text("/x"), "<outside home: custom>");
        // Idempotent: a second pass (downstream sanitizers) changes nothing.
        let once = r.text("a /x/alice/b and /x/bob/c");
        assert_eq!(once, "a ~/b and <outside home: custom>/bob/c");
        assert_eq!(r.text(&once), once);
    }

    #[test]
    fn redaction_is_separator_agnostic() {
        let r = Redactor::new(
            Some(Path::new("/x/alice")),
            &[ExternalRoot {
                path: PathBuf::from(r"D:\Data\Codex"),
                label: "<outside home: CODEX_HOME>".into(),
            }],
        );
        assert_eq!(r.text(r"\x\alice\a"), r"~\a");
        assert_eq!(r.text(r"/x\alice/a"), "~/a");
        assert_eq!(
            r.text(r"D:/Data\Codex/s.sqlite"),
            "<outside home: CODEX_HOME>/s.sqlite"
        );
        // Case: only Windows file systems are case-insensitive.
        let upper = r.text(r"d:\DATA\codex\s");
        if cfg!(windows) {
            assert_eq!(upper, r"<outside home: CODEX_HOME>\s");
        } else {
            assert_eq!(upper, r"d:\DATA\codex\s");
        }
    }

    #[test]
    fn lexically_under_ignores_link_targets() {
        assert!(lexically_under(
            Path::new("/h/u/.claude"),
            Path::new("/h/u")
        ));
        assert!(lexically_under(Path::new("/h/u"), Path::new("/h/u")));
        assert!(lexically_under(Path::new("/h/u/x/../y"), Path::new("/h/u")));
        assert!(!lexically_under(Path::new("/h/u/../v"), Path::new("/h/u")));
        assert!(!lexically_under(Path::new("/h/u2"), Path::new("/h/u")));
    }

    #[test]
    fn store_status_recognition() {
        assert!(
            StoreStatus::Recognized {
                format: "v1".into()
            }
            .is_recognized()
        );
        assert!(
            StoreStatus::RecognizedEmpty {
                format: "v2".into()
            }
            .is_recognized()
        );
        assert!(
            !StoreStatus::UnknownFormat {
                expected: "v1".into()
            }
            .is_recognized()
        );
    }
}
