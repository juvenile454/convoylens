//! Partial coverage never undercounts.
//!
//! A wrapper (T3 Code V2 thread) is excluded from multi-session sums only if **every** `wraps`
//! link resolves to another measured, non-wrapper row of the same set. Otherwise it counts in
//! full; a partially covered share may then be counted twice (documented limit), but nothing
//! is ever lost. The case table is shared with the Vitest mirror
//! (`apps/desktop/src/test/WrapperCoverageMirror.test.ts`). All rows are SYNTHETIC.

use convoylens_core::model::{CostScope, Session, SessionLink, UsageBucket};
use convoylens_core::tree::{TreeNode, TreeOptions, build_tree, project_iid};
use convoylens_core::usage::{
    breakdown, cost_total, covered_wrapper_ids, covering_targets, daily_series, heatmap,
    hourly_tokens,
};
use convoylens_core::view::GroupBy;
use serde::Deserialize;
use std::collections::{BTreeSet, HashSet};

const NOW: f64 = 1_796_918_400.0;
const CASES: &str = include_str!("fixtures/wrapper_coverage_cases.json");

#[derive(Deserialize)]
struct CaseFile {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    rows: Vec<CaseRow>,
    covered: Vec<String>,
    total: u64,
}

#[derive(Deserialize)]
struct CaseRow {
    id: String,
    input: Option<u64>,
    output: Option<u64>,
    wraps: Vec<String>,
}

fn session(id: &str, input: Option<u64>, output: Option<u64>, wraps: &[&str]) -> Session {
    let source = if id.starts_with("t3-code:") {
        "T3 Code"
    } else {
        "Codex"
    };
    let mut s = Session::new(id, source, "default", "/synthetic/session");
    s.project = Some("synthetic-project".to_string());
    s.input_tokens = input;
    s.output_tokens = output;
    s.started_at = Some(NOW - 900.0);
    s.updated_at = Some(NOW - 600.0);
    if let (Some(i), Some(o)) = (input, output) {
        s.usage_buckets = Some(vec![UsageBucket(NOW - 600.0, i + o)]);
        s.cost_usd = Some((i + o) as f64 / 1000.0);
        s.cost_scope = Some(CostScope::Own);
    }
    if !wraps.is_empty() {
        s.links = Some(
            wraps
                .iter()
                .map(|t| SessionLink {
                    kind: "wraps".to_string(),
                    id: (*t).to_string(),
                })
                .collect(),
        );
    }
    s
}

fn case_rows(case: &Case) -> Vec<Session> {
    case.rows
        .iter()
        .map(|r| {
            let wraps: Vec<&str> = r.wraps.iter().map(String::as_str).collect();
            session(&r.id, r.input, r.output, &wraps)
        })
        .collect()
}

fn project_folder(tree: &[TreeNode]) -> &TreeNode {
    let iid = project_iid("synthetic-project");
    tree.iter().find(|n| n.iid == iid).expect("project folder")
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
fn shared_case_table_matches_the_rule() {
    let file: CaseFile = serde_json::from_str(CASES).expect("case table parses");
    assert!(file.cases.len() >= 10);
    for case in &file.cases {
        let rows = case_rows(case);
        let covered: BTreeSet<&str> = covered_wrapper_ids(&rows).into_iter().collect();
        let expected: BTreeSet<&str> = case.covered.iter().map(String::as_str).collect();
        assert_eq!(covered, expected, "{}: covered wrappers", case.name);
        assert_eq!(breakdown(&rows).total, case.total, "{}: total", case.name);
        // Row order does not matter.
        let mut reversed = rows.clone();
        reversed.reverse();
        assert_eq!(
            breakdown(&reversed).total,
            case.total,
            "{}: reversed",
            case.name
        );
        // The tree's project folder applies the same rule over the same set.
        let tree = build_tree(
            &rows,
            &HashSet::new(),
            TreeOptions {
                group_by: GroupBy::Project,
                bundle_cron: true,
                pin_running: true,
            },
        );
        assert_eq!(
            project_folder(&tree).stats.subtree_tokens,
            Some(case.total),
            "{}: tree folder",
            case.name
        );
    }
}

/// A T3 V2 thread with two complete turns (100/20 and 200/30) and two
/// strong Codex references. Only the first native rollout collected: 470, not 120.
#[test]
fn partially_covered_wrapper_counts_in_full_in_every_aggregate() {
    let wrap = || {
        session(
            "t3-code:default:wrap",
            Some(300),
            Some(50),
            &["codex:default:second", "codex:default:native"],
        )
    };
    let native = || session("codex:default:native", Some(100), Some(20), &[]);
    let second = || session("codex:default:second", Some(200), Some(30), &[]);

    let both = vec![wrap(), native(), second()];
    assert_eq!(totals(&both), [350; 4]);
    assert!((cost_total(&both).total_usd.unwrap() - 0.35).abs() < 1e-9);
    let targets = covering_targets(&both);
    let mut got = targets["t3-code:default:wrap"].clone();
    got.sort_unstable();
    assert_eq!(got, vec!["codex:default:native", "codex:default:second"]);

    let one = vec![wrap(), native()];
    assert_eq!(
        totals(&one),
        [470; 4],
        "limit: 120 may count twice, 230 never lost"
    );
    assert!((cost_total(&one).total_usd.unwrap() - 0.47).abs() < 1e-9);
    assert!(covering_targets(&one).is_empty());

    let none = vec![wrap()];
    assert_eq!(totals(&none), [350; 4]);
}
