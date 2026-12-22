//! Source health metrics, adapter coverage reporting, and diagnostic text report.

use crate::model::{CollectionSnapshot, SOURCE_ORDER};
use crate::prices::STALE_DAYS;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceHealth {
    /// Stable adapter ID (`None` for sources that only appear through sessions).
    #[serde(default)]
    pub adapter_id: Option<String>,
    pub source: String,
    pub detected: bool,
    pub accent_color: Option<String>,
    pub sessions: usize,
    pub with_tokens: usize,
    pub with_title: usize,
    pub with_parent: usize,
    pub parent_resolved: usize,
    pub with_context: usize,
    pub live: usize,
    pub duration_ms: Option<f64>,
    pub detail: Option<String>,
    /// Search locations with origin and status (full external paths are for the
    /// local Sources view only and never part of shareable output).
    #[serde(default)]
    pub locations: Vec<crate::sources::LocationReport>,
    /// Stores found, with their status.
    #[serde(default)]
    pub stores: Vec<crate::sources::StoreReport>,
}

/// Like [`source_health`], additionally redacting the given (scan) home directory to `~` in
/// every adapter `detail` string, so UI and diagnostics never show absolute home paths.
pub fn source_health_with_home(
    snapshot: &CollectionSnapshot,
    home: Option<&Path>,
) -> Vec<SourceHealth> {
    let mut health = source_health(snapshot);
    for h in &mut health {
        if let Some(detail) = h.detail.as_mut() {
            *detail = sanitize_diagnostic_text(detail, home);
        }
    }
    health
}

/// Compute per-source coverage & latency metrics from a collection snapshot.
///
/// `detail` strings are returned verbatim; use [`source_health_with_home`] for anything
/// displayed or exported.
pub fn source_health(snapshot: &CollectionSnapshot) -> Vec<SourceHealth> {
    let ids: HashSet<&str> = snapshot.sessions.iter().map(|s| s.id.as_str()).collect();
    let mut order: Vec<String> = Vec::new();
    let mut map: BTreeMap<String, SourceHealth> = BTreeMap::new();

    for adapter in &snapshot.adapters {
        if !map.contains_key(&adapter.display_name) {
            order.push(adapter.display_name.clone());
            map.insert(
                adapter.display_name.clone(),
                SourceHealth {
                    adapter_id: Some(adapter.id.clone()),
                    source: adapter.display_name.clone(),
                    detected: adapter.detected,
                    accent_color: Some(adapter.accent_color.clone()),
                    sessions: 0,
                    with_tokens: 0,
                    with_title: 0,
                    with_parent: 0,
                    parent_resolved: 0,
                    with_context: 0,
                    live: 0,
                    duration_ms: Some(adapter.duration_ms),
                    detail: adapter.detail.clone(),
                    locations: adapter.locations.clone(),
                    stores: adapter.stores.clone(),
                },
            );
        }
    }

    for s in &snapshot.sessions {
        if !map.contains_key(&s.source) {
            order.push(s.source.clone());
            map.insert(
                s.source.clone(),
                SourceHealth {
                    adapter_id: None,
                    source: s.source.clone(),
                    detected: true,
                    accent_color: None,
                    sessions: 0,
                    with_tokens: 0,
                    with_title: 0,
                    with_parent: 0,
                    parent_resolved: 0,
                    with_context: 0,
                    live: 0,
                    duration_ms: snapshot.timings_ms.get(&s.source).copied(),
                    detail: None,
                    locations: Vec::new(),
                    stores: Vec::new(),
                },
            );
        }
    }

    for row in &snapshot.sessions {
        let Some(h) = map.get_mut(&row.source) else {
            continue;
        };
        h.sessions += 1;
        if row.own_total().is_some() {
            h.with_tokens += 1;
        }
        if row.title.as_deref().is_some_and(|t| !t.is_empty())
            || row.task_label.as_deref().is_some_and(|t| !t.is_empty())
            || row.agent_name.as_deref().is_some_and(|t| !t.is_empty())
        {
            h.with_title += 1;
        }
        if let Some(pid) = row.parent_id.as_deref().filter(|p| !p.is_empty()) {
            h.with_parent += 1;
            if pid != row.id && ids.contains(pid) {
                h.parent_resolved += 1;
            }
        }
        if row.context_tokens.is_some() {
            h.with_context += 1;
        }
        if row.live == Some(true) {
            h.live += 1;
        }
    }

    // Preserve canonical SOURCE_ORDER first, then remaining sources in discovery order
    order.sort_by_key(|name| {
        SOURCE_ORDER
            .iter()
            .position(|&s| s == name)
            .unwrap_or(SOURCE_ORDER.len())
    });

    order.into_iter().filter_map(|k| map.remove(&k)).collect()
}

pub fn environment_notes(catalog_age_days: Option<f64>) -> Vec<String> {
    let mut notes = Vec::new();
    match catalog_age_days {
        None => notes.push(
            "Price catalog: not loaded. Click 'Refresh Prices' in Sources to fetch public OpenRouter rates.".to_string(),
        ),
        Some(age) if age > STALE_DAYS => notes.push(format!(
            "Price catalog: {:.0} days old (stale > {:.0}d). Click 'Refresh Prices' to update.",
            age, STALE_DAYS
        )),
        _ => {}
    }
    notes
}

fn pct(part: usize, whole: usize) -> String {
    if whole == 0 {
        "—".to_string()
    } else {
        format!("{:.1}%", 100.0 * (part as f64) / (whole as f64))
    }
}

/// Replace occurrences of the user's home directory (forward-slash and Windows backslash
/// variants) with `~` so diagnostics never leak absolute home paths / user names.
///
/// Under Windows matching ignores ASCII case (`c:\users\Alice` ≡ `C:\Users\alice`) and
/// also covers the verbatim form and the WSL view `/mnt/<drive>/…` of a drive home. Other
/// platforms match exactly as before.
pub fn sanitize_diagnostic_text(text: &str, home: Option<&Path>) -> String {
    sanitize_diagnostic_text_with(text, home, cfg!(windows))
}

fn sanitize_diagnostic_text_with(text: &str, home: Option<&Path>, windows: bool) -> String {
    let Some(home) = home else {
        return text.to_string();
    };
    let raw = home.to_string_lossy();
    let raw = if windows {
        raw.strip_prefix(r"\\?\")
            .or_else(|| raw.strip_prefix("//?/"))
            .unwrap_or(&raw)
    } else {
        &raw
    };
    let trimmed = raw.trim_end_matches(['/', '\\']);
    // Never redact a bare root ("/", "C:") — that would mangle every path separator.
    if trimmed.chars().filter(|c| *c != '/' && *c != '\\').count() < 2
        || !trimmed.contains(['/', '\\'])
    {
        return text.to_string();
    }
    let mut variants: Vec<String> = vec![
        trimmed.to_string(),
        trimmed.replace('\\', "/"),
        trimmed.replace('/', "\\"),
    ];
    if windows
        && let Some(drive) = trimmed.chars().next().filter(char::is_ascii_alphabetic)
        && let Some(rest) = trimmed
            .get(1..)
            .and_then(|r| r.strip_prefix(':'))
            .filter(|r| r.starts_with(['/', '\\']))
    {
        // WSL view of a Windows drive home.
        variants.push(format!(
            "/mnt/{}{}",
            drive.to_ascii_lowercase(),
            rest.replace('\\', "/")
        ));
    }
    variants.sort();
    variants.dedup();
    // Longest first so overlapping variants never leave partial fragments.
    variants.sort_by_key(|v| std::cmp::Reverse(v.len()));

    let mut out = text.to_string();
    for needle in &variants {
        out = replace_path_prefix(&out, needle, windows);
    }
    out
}

fn is_path_name_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.')
}

/// Replace `needle` with `~` only at path boundaries (so `/home/al` never rewrites `/home/alice`).
/// `windows` matches ASCII letters in any case and `\` and `/` interchangeably
/// (`C:\Users/ALICE\abc` is the home `C:\Users\Alice`); both foldings keep every byte offset, so
/// match positions in the folded text are valid in the original.
fn replace_path_prefix(haystack: &str, needle: &str, windows: bool) -> String {
    if needle.is_empty() {
        return haystack.to_string();
    }
    let fold = |s: &str| s.to_ascii_lowercase().replace('\\', "/");
    let (hay_cmp, needle_cmp) = if windows {
        (fold(haystack), fold(needle))
    } else {
        (haystack.to_string(), needle.to_string())
    };
    let mut out = String::with_capacity(haystack.len());
    let mut last = 0usize;
    while let Some(rel) = hay_cmp.get(last..).and_then(|h| h.find(&needle_cmp)) {
        let pos = last + rel;
        let end = pos + needle_cmp.len();
        let (Some(head), Some(matched), Some(tail)) = (
            haystack.get(..pos),
            haystack.get(pos..end),
            haystack.get(end..),
        ) else {
            break;
        };
        let boundary_before = head
            .chars()
            .next_back()
            .is_none_or(|c| !is_path_name_char(c));
        let boundary_after = tail.chars().next().is_none_or(|c| !is_path_name_char(c));
        out.push_str(haystack.get(last..pos).unwrap_or_default());
        if boundary_before && boundary_after {
            out.push('~');
        } else {
            out.push_str(matched);
        }
        last = end;
    }
    out.push_str(haystack.get(last..).unwrap_or_default());
    out
}

/// Format an ASCII doctor/diagnostics report suitable for CLI or clipboard copy (metadata counts only).
///
/// Home directory paths are redacted to `~` using the current user's home directory.
pub fn doctor_report(snapshot: &CollectionSnapshot, notes: &[String]) -> String {
    doctor_report_with_home(snapshot, notes, dirs::home_dir().as_deref())
}

/// Like [`doctor_report`], redacting the given (scan) home directory to `~` in every line.
pub fn doctor_report_with_home(
    snapshot: &CollectionSnapshot,
    notes: &[String],
    home: Option<&Path>,
) -> String {
    let health = source_health_with_home(snapshot, home);
    let mut table: Vec<Vec<String>> = vec![vec![
        "Source".into(),
        "Status".into(),
        "Sessions".into(),
        "Tokens".into(),
        "Titles".into(),
        "Parents".into(),
        "Resolved".into(),
        "Context".into(),
        "Live".into(),
        "Time ms".into(),
    ]];

    for h in &health {
        table.push(vec![
            h.source.clone(),
            if h.detected { "detected" } else { "absent" }.into(),
            h.sessions.to_string(),
            pct(h.with_tokens, h.sessions),
            pct(h.with_title, h.sessions),
            pct(h.with_parent, h.sessions),
            pct(h.parent_resolved, h.with_parent),
            pct(h.with_context, h.sessions),
            h.live.to_string(),
            h.duration_ms
                .map(|ms| format!("{ms:.1}"))
                .unwrap_or_else(|| "—".into()),
        ]);
    }

    let cols = table[0].len();
    let widths: Vec<usize> = (0..cols)
        .map(|c| {
            table
                .iter()
                .map(|r| r[c].chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();

    let mut lines: Vec<String> = table
        .iter()
        .map(|row| {
            row.iter()
                .enumerate()
                .map(|(i, cell)| {
                    if i <= 1 {
                        format!("{cell:<width$}", width = widths[i])
                    } else {
                        format!("{cell:>width$}", width = widths[i])
                    }
                })
                .collect::<Vec<_>>()
                .join(" | ")
                .trim_end()
                .to_string()
        })
        .collect();

    lines.push(String::new());
    lines.push(format!(
        "Total scan: {:.1} ms | Sessions: {} | Warnings: {}",
        snapshot.total_duration_ms,
        snapshot.sessions.len(),
        snapshot.warnings.len()
    ));
    if !snapshot.warnings.is_empty() {
        const MAX_REPORT_WARNINGS: usize = 20;
        lines.push("Warnings:".to_string());
        for w in snapshot.warnings.iter().take(MAX_REPORT_WARNINGS) {
            lines.push(format!("- {w}"));
        }
        if snapshot.warnings.len() > MAX_REPORT_WARNINGS {
            lines.push(format!(
                "- … and {} more warning(s)",
                snapshot.warnings.len() - MAX_REPORT_WARNINGS
            ));
        }
    }
    if notes.is_empty() {
        lines.push("Environment notes: none".to_string());
    } else {
        lines.push("Environment notes:".to_string());
        for note in notes {
            lines.push(format!("- {note}"));
        }
    }
    sanitize_diagnostic_text(&lines.join("\n"), home)
}

#[cfg(test)]
mod windows_sanitize_tests {
    //! Diagnostic redaction with explicit path conventions (SYNTHETIC paths).
    use super::*;

    #[test]
    fn windows_redaction_ignores_ascii_case_and_covers_wsl_and_verbatim() {
        let home = Path::new(r"C:\Users\Alice");
        let text = r"a c:\users\alice\x.db b C:/USERS/ALICE/y c /mnt/c/Users/alice/z d \\?\C:\Users\Alice\w e C:\Users\Alice2\keep";
        assert_eq!(
            sanitize_diagnostic_text_with(text, Some(home), true),
            r"a ~\x.db b ~/y c ~/z d \\?\~\w e C:\Users\Alice2\keep"
        );
        // Verbatim home.
        assert_eq!(
            sanitize_diagnostic_text_with(
                r"at c:\users\alice\x",
                Some(Path::new(r"\\?\C:\Users\Alice")),
                true
            ),
            r"at ~\x"
        );
        // Unicode user name: ASCII parts fold, the rest is compared exactly.
        let uni = Path::new(r"C:\Users\Jörg Ä");
        assert_eq!(
            sanitize_diagnostic_text_with(r"x C:\USERS\Jörg Ä\p", Some(uni), true),
            r"x ~\p"
        );
    }

    #[test]
    fn unix_redaction_stays_case_sensitive() {
        let home = Path::new("/home/alice");
        assert_eq!(
            sanitize_diagnostic_text_with("a /home/alice/x b /home/Alice/y", Some(home), false),
            "a ~/x b /home/Alice/y"
        );
        let drive = Path::new(r"C:\Users\Alice");
        assert_eq!(
            sanitize_diagnostic_text_with(r"c:\users\alice /mnt/c/Users/Alice", Some(drive), false),
            r"c:\users\alice /mnt/c/Users/Alice"
        );
    }

    #[test]
    fn non_ascii_text_never_panics() {
        let home = Path::new(r"C:\Users\ä");
        for text in ["ä", "Ä€", r"C:\Users\ä€", "€c:/users/ä"] {
            for windows in [true, false] {
                let _ = sanitize_diagnostic_text_with(text, Some(home), windows);
            }
        }
    }

    /// Under Windows conventions the known home is found with any
    /// ASCII case **and** any mix of `\` and `/`; nothing of the user name is left. The
    /// boundary rule still holds (`Alice2` is another user). SYNTHETIC paths.
    #[test]
    fn windows_redaction_accepts_mixed_separators() {
        let home = Path::new(r"C:\Users\Alice");
        for (input, expected) in [
            (r"C:\Users\ALICE\abc", r"~\abc"),
            (r"C:\Users/ALICE\abc", r"~\abc"),
            (r"c:/USERS\Alice/abc", "~/abc"),
            (r"x C:/Users\alice", "x ~"),
            ("/mnt/c/Users/Alice/abc", "~/abc"),
            (r"\\?\C:/Users\ALICE\w", r"\\?\~\w"),
            (r"C:\Users/Alice2\keep", r"C:\Users/Alice2\keep"),
        ] {
            let out = sanitize_diagnostic_text_with(input, Some(home), true);
            assert_eq!(out, expected, "{input}");
            if !input.contains("Alice2") {
                assert!(!out.to_ascii_lowercase().contains("alice"), "{out}");
            }
        }
        // Mixed separators in the configured home itself.
        assert_eq!(
            sanitize_diagnostic_text_with(
                r"at C:\Users\Alice\x",
                Some(Path::new("C:/Users/Alice")),
                true
            ),
            r"at ~\x"
        );
    }
}
