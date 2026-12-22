//! Cross-source bidirectional link index (e.g. T3 Code threads wrapping Codex/Claude/Grok sessions).

use crate::model::Session;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ResolvedLink {
    pub kind: String,
    pub target_id: String,
}

/// Link kind of a wrapper session (e.g. a T3 Code thread) pointing at the native session it
/// drives. Global aggregates skip covered wrappers (`usage::covered_wrapper_ids`).
pub const WRAPS_LINK: &str = "wraps";

fn inverse_kind(kind: &str) -> Option<&'static str> {
    match kind {
        WRAPS_LINK => Some("wrapped_by"),
        "wrapped_by" => Some(WRAPS_LINK),
        _ => None,
    }
}

/// Build `session_id -> [(kind, other_id)]` in both directions; drops unresolved or self-referential targets.
pub fn link_index(sessions: &[Session]) -> BTreeMap<String, Vec<ResolvedLink>> {
    let ids: HashSet<&str> = sessions.iter().map(|s| s.id.as_str()).collect();
    let mut sets: BTreeMap<String, BTreeSet<ResolvedLink>> = BTreeMap::new();

    for row in sessions {
        let Some(ref links) = row.links else { continue };
        for link in links {
            let Some(inv) = inverse_kind(&link.kind) else {
                continue;
            };
            if link.id == row.id || !ids.contains(link.id.as_str()) {
                continue;
            }
            sets.entry(row.id.clone())
                .or_default()
                .insert(ResolvedLink {
                    kind: link.kind.clone(),
                    target_id: link.id.clone(),
                });
            sets.entry(link.id.clone())
                .or_default()
                .insert(ResolvedLink {
                    kind: inv.to_string(),
                    target_id: row.id.clone(),
                });
        }
    }

    sets.into_iter()
        .map(|(k, set)| (k, set.into_iter().collect()))
        .collect()
}
