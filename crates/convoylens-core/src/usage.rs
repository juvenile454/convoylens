//! Usage analytics: token breakdowns, cache efficiency, 24h hourly bars, burn rate,
//! deduplicated recorded cost totals, daily stacked series, and 7x24 activity heatmap.

use crate::links::WRAPS_LINK;
use crate::model::{BUCKET_SECONDS, CostScope, Session};
use chrono::{Datelike, Duration, Local, TimeZone, Timelike};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub const DEFAULT_HOURS: usize = 24;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct TokenBreakdown {
    pub fresh_input: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub unclassified_input: u64,
    pub output: u64,
    pub total: u64,
    pub cache_share: Option<f64>,
    pub cache_fraction: Option<f64>,
    pub measurable: usize,
    pub cache_measurable: usize,
    pub count: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CostSummary {
    pub total_usd: Option<f64>,
    pub rows_with_cost: usize,
    pub total_rows: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailyPoint {
    pub date: String,
    pub by_source: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailySeriesResult {
    pub days: Vec<DailyPoint>,
    /// Sources whose tokens fell back to `updated_at` attribution because they lack `usage_buckets`.
    pub attributed_sources: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HeatmapResult {
    /// `[weekday 0=Mon..6=Sun][hour 0..23]` token totals over the trailing window.
    pub grid: [[u64; 24]; 7],
    /// Sources lacking 5-min `usage_buckets` whose session totals were attributed by session timestamps.
    pub attributed_sources: Vec<String>,
    pub active_cells: usize,
    pub total_tokens: u64,
}

/// Wrapper rows whose usage is already counted through the session they wrap.
///
/// Rule: a row whose `wraps` links **all** resolve to **other rows of the same set** is a
/// second view of the same measurement (e.g. a T3 Code thread mirroring the token usage of the
/// native Codex/Claude sessions it drives). Global aggregates (token breakdown, recorded and
/// estimated cost, hourly/daily/heatmap series) count the wrapped native rows and skip the
/// wrapper. The wrapper stays visible with its own numbers; only the sums ignore it.
///
/// The wrapper counts in full as soon as one of its `wraps` links does not cover: the target
/// is not in the set (filtered out, not collected, unresolved ID), the link is empty or points
/// at the wrapper itself, the target carries no own token total (`own_total() == None`), or
/// the target is itself a wrapper with a resolved target in the set (so wrapper chains and
/// `wraps` cycles never drop every member of the chain). Its total cannot be split per
/// target, so skipping it would lose the uncovered share. **Documented limit:** with partial
/// coverage the covered share counts twice; nothing is ever undercounted.
/// `SessionLink` carries no strength: every `wraps` link an adapter emits counts as a link.
///
/// The same rule applies to every other multi-session sum with that sum's members as the
/// set: tree folder/bundle/chain/subtree sums (`tree::compute_stats`), per-project summaries
/// and the desktop/frontend totals. See [`covering_targets`] for the generic form.
pub fn covered_wrapper_ids(rows: &[Session]) -> HashSet<&str> {
    covering_targets(rows).into_keys().collect()
}

/// Wrapper-covered-once rule ([`covered_wrapper_ids`]) over an arbitrary set of rows: maps
/// every covered wrapper ID to its wrapped target IDs in the same set (non-empty,
/// deduplicated; a wrapper is only covered if every `wraps` link covers). The keys are
/// exactly the rows a multi-session sum over `rows` must skip.
pub fn covering_targets<'a, I>(rows: I) -> HashMap<&'a str, Vec<&'a str>>
where
    I: IntoIterator<Item = &'a Session>,
{
    let rows: Vec<&'a Session> = rows.into_iter().collect();
    let ids: HashSet<&'a str> = rows.iter().map(|r| r.id.as_str()).collect();
    let resolves = |row: &Session, id: &str| !id.is_empty() && id != row.id && ids.contains(id);
    // Every `wraps` link of each row (a row without such links is no wrapper).
    let links: Vec<Vec<&'a str>> = rows
        .iter()
        .map(|row| {
            row.links
                .iter()
                .flatten()
                .filter(|l| l.kind == WRAPS_LINK)
                .map(|l| l.id.as_str())
                .collect()
        })
        .collect();
    // Rows with at least one resolved `wraps` link never qualify as a covering target, so
    // wrapper chains and `wraps` cycles never drop every member.
    let wrappers: HashSet<&'a str> = rows
        .iter()
        .zip(&links)
        .filter(|(row, targets)| targets.iter().any(|t| resolves(row, t)))
        .map(|(r, _)| r.id.as_str())
        .collect();
    let measured: HashSet<&'a str> = rows
        .iter()
        .filter(|r| r.own_total().is_some())
        .map(|r| r.id.as_str())
        .collect();
    let mut out: HashMap<&'a str, Vec<&'a str>> = HashMap::new();
    for (row, targets) in rows.iter().zip(links) {
        // Covered only if EVERY link resolves to another measured, non-wrapper row of the
        // set: a partially covered wrapper counts in full, never less.
        let all_cover = !targets.is_empty()
            && targets
                .iter()
                .all(|t| resolves(row, t) && !wrappers.contains(t) && measured.contains(t));
        if all_cover {
            let entry = out.entry(row.id.as_str()).or_default();
            for t in targets {
                if !entry.contains(&t) {
                    entry.push(t);
                }
            }
        }
    }
    out
}

/// The rows global aggregates count: `rows` without [`covered_wrapper_ids`].
pub fn aggregate_rows(rows: &[Session]) -> Vec<&Session> {
    let covered = covered_wrapper_ids(rows);
    rows.iter()
        .filter(|r| !covered.contains(r.id.as_str()))
        .collect()
}

/// Aggregate own token counters across rows without double-counting cache or inventing missing values.
///
/// Wrapper rows covered by their wrapped session ([`covered_wrapper_ids`]) are not counted
/// (neither in `count` nor in any sum).
pub fn breakdown(rows: &[Session]) -> TokenBreakdown {
    let mut out = TokenBreakdown::default();
    let mut cache_scoped_output: u64 = 0;
    let mut cache_scoped_total: u64 = 0;

    for row in aggregate_rows(rows) {
        out.count += 1;
        let Some(total) = row.own_total() else {
            continue;
        };
        let row_out = row.output_tokens.unwrap_or(0);
        let row_in = row.input_tokens.unwrap_or(0);
        out.measurable += 1;
        out.total = out.total.saturating_add(total);
        out.output = out.output.saturating_add(row_out);
        if let Some(fresh) = row.fresh_input() {
            out.cache_measurable += 1;
            out.fresh_input = out.fresh_input.saturating_add(fresh);
            out.cache_read = out
                .cache_read
                .saturating_add(row.cache_read_tokens.unwrap_or(0));
            out.cache_write = out
                .cache_write
                .saturating_add(row.cache_write_tokens.unwrap_or(0));
            cache_scoped_output = cache_scoped_output.saturating_add(row_out);
            cache_scoped_total = cache_scoped_total.saturating_add(total);
        } else {
            out.unclassified_input = out.unclassified_input.saturating_add(row_in);
        }
    }
    if out.cache_measurable > 0 && cache_scoped_total > 0 {
        out.cache_share = Some(out.cache_read as f64 / cache_scoped_total as f64);
    }
    if out.cache_measurable > 0 {
        let cache = out.cache_read.saturating_add(out.cache_write);
        let denom = out
            .fresh_input
            .saturating_add(cache)
            .saturating_add(cache_scoped_output);
        if denom > 0 {
            out.cache_fraction = Some(cache as f64 / denom as f64);
        }
    }
    out
}

/// Hourly token totals over the last `hours` hours: index 0 = oldest hour, last index = current hour.
/// Covered wrapper rows ([`covered_wrapper_ids`]) are skipped.
pub fn hourly_tokens(rows: &[Session], now: f64, hours: usize) -> Vec<u64> {
    let mut values = vec![0u64; hours];
    if hours == 0 || !now.is_finite() {
        return values;
    }
    for row in aggregate_rows(rows) {
        let Some(ref buckets) = row.usage_buckets else {
            continue;
        };
        for bucket in buckets {
            if !bucket.0.is_finite() || bucket.0 > now {
                continue;
            }
            let age = ((now - bucket.0) / 3600.0).floor();
            if age >= 0.0 && (age as usize) < hours {
                let idx = hours - 1 - (age as usize);
                values[idx] = values[idx].saturating_add(bucket.1);
            }
        }
    }
    values
}

/// `(rows_with_valid_buckets, total_rows)`.
pub fn bucket_coverage(rows: &[Session]) -> (usize, usize) {
    let with_buckets = rows
        .iter()
        .filter(|row| {
            row.usage_buckets
                .as_ref()
                .is_some_and(|bs| bs.iter().any(|b| b.0.is_finite()))
        })
        .count();
    (with_buckets, rows.len())
}

/// Tokens per minute over the last `window_secs` seconds (default 900s = 15m), or `None` if no buckets exist.
pub fn burn_rate(row: &Session, now: f64, window_secs: f64) -> Option<f64> {
    let buckets = row.usage_buckets.as_ref()?;
    if !now.is_finite() || !window_secs.is_finite() || window_secs <= 0.0 {
        return None;
    }
    let start = now - window_secs;
    let upper = now + BUCKET_SECONDS as f64;
    let sum: u64 = buckets
        .iter()
        .filter(|b| b.0.is_finite() && b.0 >= start && b.0 <= upper)
        .map(|b| b.1)
        .fold(0u64, u64::saturating_add);
    Some(sum as f64 / (window_secs / 60.0))
}

fn valid_cost(row: &Session) -> Option<f64> {
    row.cost_usd.filter(|c| c.is_finite() && *c >= 0.0)
}

/// Deterministically break cycles in a `child -> parent` map by cutting the lexicographically smallest ID.
fn acyclic_parents<'a>(rows: &'a [Session]) -> HashMap<&'a str, &'a str> {
    let mut by_id: HashSet<&'a str> = HashSet::with_capacity(rows.len());
    for r in rows {
        if !r.id.is_empty() {
            by_id.insert(r.id.as_str());
        }
    }
    let mut parent_of: HashMap<&'a str, &'a str> = HashMap::new();
    for r in rows {
        if let Some(pid) = r.parent_id.as_deref()
            && !pid.is_empty()
            && pid != r.id
            && by_id.contains(pid)
        {
            parent_of.insert(r.id.as_str(), pid);
        }
    }

    let mut done: HashSet<&'a str> = HashSet::new();
    let keys: Vec<&'a str> = parent_of.keys().copied().collect();
    for start in keys {
        if done.contains(start) || !parent_of.contains_key(start) {
            continue;
        }
        let mut path: Vec<&'a str> = Vec::new();
        let mut pos: HashMap<&'a str, usize> = HashMap::new();
        let mut cur = Some(start);
        while let Some(id) = cur {
            if done.contains(id) {
                break;
            }
            if let Some(&cycle_start) = pos.get(id) {
                if let Some(&smallest) = path[cycle_start..].iter().min() {
                    parent_of.remove(smallest);
                }
                break;
            }
            pos.insert(id, path.len());
            path.push(id);
            cur = parent_of.get(id).copied();
        }
        for id in path {
            done.insert(id);
        }
    }
    parent_of
}

/// Sum recorded `cost_usd`, avoiding double-counting descendants when any proper ancestor in `rows`
/// already reports a valid `CostScope::Tree` total (including via `root_id` when intermediate parents
/// are filtered out). Covered wrapper rows ([`covered_wrapper_ids`]) are neither summed nor
/// part of `total_rows`.
pub fn cost_total(rows: &[Session]) -> CostSummary {
    let by_id: HashMap<&str, &Session> = rows.iter().map(|r| (r.id.as_str(), r)).collect();
    let parent_of = acyclic_parents(rows);
    let counted = aggregate_rows(rows);
    let mut total = 0.0f64;
    let mut count = 0usize;

    for &row in &counted {
        let Some(cost) = valid_cost(row) else {
            continue;
        };

        let mut covered_by_tree_ancestor = false;
        let mut cur = parent_of.get(row.id.as_str()).copied();
        let mut seen = HashSet::new();
        seen.insert(row.id.as_str());
        while let Some(pid) = cur {
            if !seen.insert(pid) {
                break;
            }
            if let Some(&anc) = by_id.get(pid)
                && anc.cost_scope == Some(CostScope::Tree)
                && valid_cost(anc).is_some()
            {
                covered_by_tree_ancestor = true;
                break;
            }
            cur = parent_of.get(pid).copied();
        }

        // Also check `root_id` when an intermediate parent was filtered out of `rows`
        if !covered_by_tree_ancestor
            && let Some(root_id) = row.root_id.as_deref()
            && !root_id.is_empty()
            && root_id != row.id
            && let Some(&root) = by_id.get(root_id)
            && root.cost_scope == Some(CostScope::Tree)
            && valid_cost(root).is_some()
        {
            covered_by_tree_ancestor = true;
        }

        if covered_by_tree_ancestor {
            continue;
        }
        total += cost;
        count += 1;
    }
    CostSummary {
        total_usd: (count > 0).then_some(total),
        rows_with_cost: count,
        total_rows: counted.len(),
    }
}

fn local_datetime(epoch: f64) -> Option<chrono::DateTime<Local>> {
    if !epoch.is_finite() {
        return None;
    }
    let secs = epoch.trunc() as i64;
    Local.timestamp_opt(secs, 0).single()
}

/// Daily stacked token series by source for the last `days` local calendar days.
/// Covered wrapper rows ([`covered_wrapper_ids`]) are skipped.
pub fn daily_series(rows: &[Session], days: usize, now: f64) -> DailySeriesResult {
    if days == 0 || !now.is_finite() {
        return DailySeriesResult {
            days: Vec::new(),
            attributed_sources: Vec::new(),
        };
    }
    let today = local_datetime(now).unwrap_or_else(Local::now).date_naive();
    let mut keys: Vec<String> = Vec::with_capacity(days);
    let mut map: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
    for i in 0..days {
        let offset = (days - 1 - i) as i64;
        let date = (today - Duration::days(offset))
            .format("%Y-%m-%d")
            .to_string();
        map.insert(date.clone(), BTreeMap::new());
        keys.push(date);
    }

    let mut attributed: BTreeSet<String> = BTreeSet::new();
    for row in aggregate_rows(rows) {
        let source = if row.source.is_empty() {
            "?".to_string()
        } else {
            row.source.clone()
        };
        if let Some(ref buckets) = row.usage_buckets {
            for b in buckets {
                if let Some(dt) = local_datetime(b.0) {
                    let day = dt.date_naive().format("%Y-%m-%d").to_string();
                    if let Some(entry) = map.get_mut(&day) {
                        let val = entry.entry(source.clone()).or_insert(0);
                        *val = val.saturating_add(b.1);
                    }
                }
            }
            continue;
        }
        if let (Some(total), Some(updated)) = (row.own_total(), row.updated_at)
            && total > 0
            && let Some(dt) = local_datetime(updated)
        {
            let day = dt.date_naive().format("%Y-%m-%d").to_string();
            if let Some(entry) = map.get_mut(&day) {
                let val = entry.entry(source.clone()).or_insert(0);
                *val = val.saturating_add(total);
                attributed.insert(source);
            }
        }
    }

    let points = keys
        .into_iter()
        .map(|date| {
            let by_source = map.remove(&date).unwrap_or_default();
            DailyPoint { date, by_source }
        })
        .collect();

    DailySeriesResult {
        days: points,
        attributed_sources: attributed.into_iter().collect(),
    }
}

fn local_hour_floor_epoch(dt: &chrono::DateTime<Local>) -> i64 {
    dt.timestamp() - (i64::from(dt.minute()) * 60 + i64::from(dt.second()))
}

/// 7x24 activity heatmap `[weekday 0=Mon..6=Sun][hour 0..23]` over the last `days` days.
///
/// Uses 5-minute `usage_buckets` when available; for sources without `usage_buckets`, falls back
/// honestly to session timestamp attribution (distributing evenly across local hourly slots when
/// `0 < duration <= 12h`, otherwise attributing to `updated_at`) and records those sources in
/// `attributed_sources`. Covered wrapper rows ([`covered_wrapper_ids`]) are skipped.
pub fn heatmap(rows: &[Session], days: usize, now: f64) -> HeatmapResult {
    let mut grid = [[0u64; 24]; 7];
    if days == 0 || !now.is_finite() {
        return HeatmapResult {
            grid,
            attributed_sources: Vec::new(),
            active_cells: 0,
            total_tokens: 0,
        };
    }
    let mut attributed: BTreeSet<String> = BTreeSet::new();
    let cutoff = now - (days as f64) * 86_400.0;
    let upper = now + BUCKET_SECONDS as f64;

    for row in aggregate_rows(rows) {
        if let Some(ref buckets) = row.usage_buckets {
            for b in buckets {
                if !b.0.is_finite() || b.0 < cutoff || b.0 > upper {
                    continue;
                }
                if let Some(dt) = local_datetime(b.0) {
                    let weekday = dt.weekday().num_days_from_monday() as usize;
                    let hour = dt.hour() as usize;
                    if weekday < 7 && hour < 24 {
                        grid[weekday][hour] = grid[weekday][hour].saturating_add(b.1);
                    }
                }
            }
            continue;
        }

        // Fallback for sources without 5-minute buckets (e.g. Hermes SQLite)
        if let (Some(total), Some(updated)) = (row.own_total(), row.updated_at)
            && total > 0
            && updated.is_finite()
            && updated >= cutoff
            && updated <= upper
        {
            let source = if row.source.is_empty() {
                "?".to_string()
            } else {
                row.source.clone()
            };
            let start = row
                .started_at
                .filter(|&s| s.is_finite() && s <= updated && (updated - s) <= 12.0 * 3600.0)
                .unwrap_or(updated)
                .max(cutoff);

            let Some(start_dt) = local_datetime(start) else {
                continue;
            };
            let Some(end_dt) = local_datetime(updated) else {
                continue;
            };
            let start_hr_ts = local_hour_floor_epoch(&start_dt);
            let end_hr_ts = local_hour_floor_epoch(&end_dt);
            let span = ((end_hr_ts - start_hr_ts) / 3600 + 1).clamp(1, 13) as u64;
            let per_slot = total / span;
            let rem = total % span;

            for i in 0..span {
                let slot_ts = (start_hr_ts + (i as i64) * 3600) as f64;
                if let Some(dt) = local_datetime(slot_ts) {
                    let weekday = dt.weekday().num_days_from_monday() as usize;
                    let hour = dt.hour() as usize;
                    if weekday < 7 && hour < 24 {
                        let add = per_slot + u64::from(i == span - 1) * rem;
                        grid[weekday][hour] = grid[weekday][hour].saturating_add(add);
                    }
                }
            }
            attributed.insert(source);
        }
    }

    let mut active_cells = 0usize;
    let mut total_tokens = 0u64;
    for day in &grid {
        for &v in day {
            if v > 0 {
                active_cells += 1;
                total_tokens = total_tokens.saturating_add(v);
            }
        }
    }

    HeatmapResult {
        grid,
        attributed_sources: attributed.into_iter().collect(),
        active_cells,
        total_tokens,
    }
}
