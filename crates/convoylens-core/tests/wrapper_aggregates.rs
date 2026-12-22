//! No double counting of wrapper sessions in global aggregates.
//!
//! A T3 Code V2 thread with a resolved `wraps` link mirrors the token usage of the native
//! Codex session it drives. Global aggregates count the measurement once (the native row);
//! the wrapper stays a visible row with its own numbers. All rows are SYNTHETIC.

use convoylens_core::model::{CostScope, Session, SessionLink, UsageBucket};
use convoylens_core::usage::{breakdown, cost_total, daily_series, heatmap, hourly_tokens};

const NOW: f64 = 1_796_918_400.0;

fn measured(id: &str, source: &str) -> Session {
    let mut s = Session::new(id, source, "default", "/synthetic/session");
    s.input_tokens = Some(100);
    s.output_tokens = Some(20);
    s.cache_read_tokens = Some(0);
    s.cache_write_tokens = Some(0);
    s.started_at = Some(NOW - 900.0);
    s.updated_at = Some(NOW - 600.0);
    s.usage_buckets = Some(vec![UsageBucket(NOW - 600.0, 120)]);
    s.cost_usd = Some(0.5);
    s.cost_scope = Some(CostScope::Own);
    s
}

fn native() -> Session {
    measured("codex:default:native-1", "Codex")
}

fn wrapper(target: &str) -> Session {
    let mut s = measured("t3:default:wrap-1", "T3 Code");
    s.links = Some(vec![SessionLink {
        kind: "wraps".to_string(),
        id: target.to_string(),
    }]);
    s
}

/// Every global token aggregate of `rows`, as one number each.
fn totals(rows: &[Session]) -> [u64; 4] {
    let daily: u64 = daily_series(rows, 14, NOW)
        .days
        .iter()
        .flat_map(|d| d.by_source.values())
        .sum();
    [
        breakdown(rows).total,
        hourly_tokens(rows, NOW, 24).iter().sum(),
        daily,
        heatmap(rows, 28, NOW).total_tokens,
    ]
}

#[test]
fn wrapper_with_resolved_target_is_counted_once() {
    let rows = vec![native(), wrapper("codex:default:native-1")];
    assert_eq!(totals(&rows), [120; 4], "Codex 100/20 + T3 wrapper 100/20");
    let bd = breakdown(&rows);
    assert_eq!((bd.measurable, bd.count), (1, 1));
    assert_eq!(bd.output, 20);
    let cost = cost_total(&rows);
    assert_eq!(cost.total_usd, Some(0.5));
    assert_eq!((cost.rows_with_cost, cost.total_rows), (1, 1));
    // Order of rows does not matter.
    let reversed = vec![wrapper("codex:default:native-1"), native()];
    assert_eq!(totals(&reversed), [120; 4]);
}

#[test]
fn wrapper_counts_when_its_target_is_not_in_the_set() {
    // Target filtered out / not collected / unresolved ID.
    let rows = vec![wrapper("codex:default:native-1")];
    assert_eq!(totals(&rows), [120; 4]);
    assert_eq!(cost_total(&rows).total_usd, Some(0.5));
    let rows = vec![native(), wrapper("codex:default:other")];
    assert_eq!(totals(&rows), [240; 4], "unresolved link: two measurements");
}

#[test]
fn wrapper_counts_when_its_target_has_no_measurement() {
    let mut target = native();
    target.input_tokens = None;
    target.output_tokens = None;
    target.usage_buckets = None;
    target.cost_usd = None;
    let rows = vec![target, wrapper("codex:default:native-1")];
    assert_eq!(totals(&rows), [120; 4]);
    assert_eq!(breakdown(&rows).measurable, 1);
}

#[test]
fn non_wraps_links_and_self_links_do_not_exclude() {
    let mut other_kind = wrapper("codex:default:native-1");
    other_kind.links = Some(vec![SessionLink {
        kind: "wrapped_by".to_string(),
        id: "codex:default:native-1".to_string(),
    }]);
    assert_eq!(totals(&[native(), other_kind]), [240; 4]);
    let self_link = wrapper("t3:default:wrap-1");
    assert_eq!(totals(&[self_link]), [120; 4]);
}

#[test]
fn wraps_cycles_never_drop_every_member() {
    let mut a = measured("t3:default:a", "T3 Code");
    a.links = Some(vec![SessionLink {
        kind: "wraps".to_string(),
        id: "t3:default:b".to_string(),
    }]);
    let mut b = measured("t3:default:b", "T3 Code");
    b.links = Some(vec![SessionLink {
        kind: "wraps".to_string(),
        id: "t3:default:a".to_string(),
    }]);
    // Both are wrappers with a resolved target, so neither qualifies as a counted target.
    assert_eq!(totals(&[a, b]), [240; 4]);
}
