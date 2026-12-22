//! Period/attribute/search filtering, single-pass O(n) facet counts, and cycle-safe ancestor resolution.

use crate::model::{SOURCE_ORDER, Session};
use crate::view::{NO_PROJECT, Period, ViewState};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FacetEntry {
    pub name: String,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FacetCounts {
    pub period: BTreeMap<String, usize>,
    pub source: BTreeMap<String, usize>,
    pub project: Vec<FacetEntry>,
    pub channel: Vec<FacetEntry>,
    pub model: Vec<FacetEntry>,
}

pub fn in_period(row: &Session, period: Period, now: f64) -> bool {
    in_period_with_custom(row, period, None, now)
}

pub fn in_period_with_custom(
    row: &Session,
    period: Period,
    custom_hours: Option<u32>,
    now: f64,
) -> bool {
    match period {
        Period::All => true,
        Period::Live => row.is_running(),
        Period::Hour1h | Period::Day24h | Period::Days7d | Period::Custom => {
            if row.is_running() {
                return true;
            }
            let Some(limit) = period.window_seconds_with_custom(custom_hours) else {
                return true;
            };
            row.updated_at.is_some_and(|u| u >= now - limit)
        }
    }
}

fn contains_case_insensitive(haystack: &str, needle_lower: &str) -> bool {
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let nb = needle_lower.as_bytes();
        let hb = haystack.as_bytes();
        if nb.is_empty() {
            return true;
        }
        if nb.len() > hb.len() {
            return false;
        }
        hb.windows(nb.len()).any(|w| w.eq_ignore_ascii_case(nb))
    } else {
        haystack.to_lowercase().contains(needle_lower)
    }
}

fn matches_search(row: &Session, needle: &str) -> bool {
    let fields: [Option<&str>; 11] = [
        row.title.as_deref(),
        row.model.as_deref(),
        Some(row.source.as_str()),
        Some(row.profile.as_str()),
        Some(row.id.as_str()),
        row.project.as_deref(),
        row.agent_type.as_deref(),
        row.agent_name.as_deref(),
        row.task_label.as_deref(),
        row.git_branch.as_deref(),
        row.channel.as_deref(),
    ];
    fields
        .into_iter()
        .flatten()
        .any(|val| contains_case_insensitive(val, needle))
}

fn has_project(row: &Session, project: Option<&str>) -> bool {
    match project {
        None => true,
        Some(p) if p == NO_PROJECT => row.project.as_deref().is_none_or(str::is_empty),
        Some(p) => row.project.as_deref() == Some(p),
    }
}

fn has_model(row: &Session, model: Option<&str>) -> bool {
    let Some(m) = model else {
        return true;
    };
    if row.model.as_deref() == Some(m) {
        return true;
    }
    row.model_usage
        .as_ref()
        .is_some_and(|list| list.iter().any(|u| u.model == m))
}

fn attribute_flags(row: &Session, state: &ViewState, needle: &str) -> [bool; 5] {
    [
        state.source == "all" || row.source == state.source,
        has_project(row, state.project.as_deref()),
        has_model(row, state.model.as_deref()),
        state
            .channel
            .as_deref()
            .is_none_or(|c| row.channel.as_deref() == Some(c)),
        needle.is_empty() || matches_search(row, needle),
    ]
}

/// Filter sessions by period, attribute filters, and search query; running sessions sort first, then newest.
pub fn filter_rows(rows: &[Session], state: &ViewState, now: f64) -> Vec<Session> {
    let needle = state.search.trim().to_lowercase();
    let mut out: Vec<Session> = rows
        .iter()
        .filter(|row| {
            attribute_flags(row, state, &needle)
                .into_iter()
                .all(|ok| ok)
                && in_period_with_custom(row, state.period, state.custom_hours, now)
        })
        .cloned()
        .collect();

    out.sort_by(|a, b| {
        let ra = !a.is_running();
        let rb = !b.is_running();
        ra.cmp(&rb).then_with(|| {
            let ta = a.updated_at.unwrap_or(0.0);
            let tb = b.updated_at.unwrap_or(0.0);
            tb.total_cmp(&ta)
        })
    });
    out
}

/// Single-pass O(n) facet counts where each facet excludes its own filter while respecting all others.
pub fn facet_counts(rows: &[Session], state: &ViewState, now: f64) -> FacetCounts {
    let needle = state.search.trim().to_lowercase();
    let mut period: BTreeMap<String, usize> = Period::ALL
        .iter()
        .map(|p| (p.as_str().to_string(), 0))
        .collect();
    let mut source: BTreeMap<String, usize> = BTreeMap::new();
    source.insert("all".to_string(), 0);
    for &s in SOURCE_ORDER {
        source.insert(s.to_string(), 0);
    }
    let mut projects: HashMap<String, usize> = HashMap::new();
    let mut models: HashMap<String, usize> = HashMap::new();
    let mut channels: HashMap<String, usize> = HashMap::new();

    for row in rows {
        let flags = attribute_flags(row, state, &needle);
        let mut failed_idx: Option<usize> = None;
        let mut failed_count = 0usize;
        for (i, ok) in flags.into_iter().enumerate() {
            if !ok {
                failed_count += 1;
                failed_idx = Some(i);
            }
        }
        if failed_count > 1 {
            continue;
        }
        if failed_count == 0 {
            for p in Period::ALL {
                if in_period_with_custom(row, p, state.custom_hours, now) {
                    *period.entry(p.as_str().to_string()).or_insert(0) += 1;
                }
            }
        }
        if !in_period_with_custom(row, state.period, state.custom_hours, now) {
            continue;
        }
        // Index mapping: 0 = source, 1 = project, 2 = model, 3 = channel, 4 = search
        if matches!(failed_idx, None | Some(0)) && !row.source.is_empty() {
            *source.entry("all".to_string()).or_insert(0) += 1;
            *source.entry(row.source.clone()).or_insert(0) += 1;
        }
        if matches!(failed_idx, None | Some(1)) {
            let name = match row.project.as_deref() {
                Some(p) if !p.is_empty() => p.to_string(),
                _ => NO_PROJECT.to_string(),
            };
            *projects.entry(name).or_insert(0) += 1;
        }
        if matches!(failed_idx, None | Some(2)) {
            let mut seen_models: HashSet<&str> = HashSet::new();
            if let Some(ref m) = row.model
                && !m.is_empty()
                && seen_models.insert(m.as_str())
            {
                *models.entry(m.clone()).or_insert(0) += 1;
            }
            if let Some(ref usage) = row.model_usage {
                for u in usage {
                    if !u.model.is_empty() && seen_models.insert(u.model.as_str()) {
                        *models.entry(u.model.clone()).or_insert(0) += 1;
                    }
                }
            }
        }
        if matches!(failed_idx, None | Some(3))
            && let Some(ref c) = row.channel
            && !c.is_empty()
        {
            *channels.entry(c.clone()).or_insert(0) += 1;
        }
    }

    FacetCounts {
        period,
        source,
        project: ranked(projects),
        channel: ranked(channels),
        model: ranked(models),
    }
}

fn ranked(counts: HashMap<String, usize>) -> Vec<FacetEntry> {
    let mut entries: Vec<FacetEntry> = counts
        .into_iter()
        .map(|(name, count)| FacetEntry { name, count })
        .collect();
    entries.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
    entries
}

/// Count search matches (respecting all attribute filters) hidden by the active period.
pub fn outside_period_hits(rows: &[Session], state: &ViewState, now: f64) -> usize {
    let needle = state.search.trim().to_lowercase();
    if needle.is_empty() {
        return 0;
    }
    rows.iter()
        .filter(|row| {
            attribute_flags(row, state, &needle)
                .into_iter()
                .all(|ok| ok)
                && !in_period_with_custom(row, state.period, state.custom_hours, now)
        })
        .count()
}

/// Expand matched rows with all cycle-safe ancestors in strict O(n); returns `(shown_rows, context_only_ids)`.
pub fn with_ancestors(
    matches: &[Session],
    all_rows: &[Session],
) -> (Vec<Session>, HashSet<String>) {
    let by_id: HashMap<&str, &Session> = all_rows.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut shown_ids: HashSet<&str> = HashSet::with_capacity(matches.len());
    let mut shown: Vec<Session> = Vec::with_capacity(matches.len());

    for row in matches {
        if shown_ids.insert(row.id.as_str()) {
            shown.push(row.clone());
        }
    }

    let mut context: HashSet<String> = HashSet::new();
    for row in matches {
        let mut parent = row.parent_id.as_deref();
        while let Some(pid) = parent {
            let Some(&parent_row) = by_id.get(pid) else {
                break;
            };
            // Every node already in `shown_ids` either is in `matches` (walked by outer loop)
            // or already had its full ancestor chain walked when inserted into `context`.
            if !shown_ids.insert(parent_row.id.as_str()) {
                break;
            }
            context.insert(parent_row.id.clone());
            shown.push(parent_row.clone());
            parent = parent_row.parent_id.as_deref();
        }
    }

    (shown, context)
}
