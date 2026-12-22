//! Synthetic unit tests for the ConvoyLens core engine. All fixtures below are synthetic
//! (no live agent data); paths like `/home/alice` are fabricated.

use convoylens_core::export::{
    ExportError, ExportFormat, export_rows, export_rows_guarded, validate_export_target,
};
use convoylens_core::filters::{facet_counts, filter_rows, outside_period_hits, with_ancestors};
use convoylens_core::health::{
    doctor_report, doctor_report_with_home, environment_notes, sanitize_diagnostic_text,
    source_health,
};
use convoylens_core::links::link_index;
use convoylens_core::model::{
    AdapterDiscovery, CollectionSnapshot, CostScope, ModelUsage, Relation, Session, SessionLink,
    Status, UsageBucket, fingerprint, prefixed_id,
};
use convoylens_core::prices::{
    CatalogData, CatalogModel, ModelPricing, PriceCatalog, normalize_model,
};
use convoylens_core::settings::{AppSettings, clamp_ui_scale, load_settings, save_settings};
use convoylens_core::tree::{NodeKind, RUNNING_KEY, TreeOptions, build_tree, project_iid};
use convoylens_core::usage::{
    breakdown, bucket_coverage, burn_rate, cost_total, daily_series, heatmap, hourly_tokens,
};
use convoylens_core::view::{
    DEFAULT_CUSTOM_PERIOD_HOURS, GroupBy, MAX_CUSTOM_PERIOD_HOURS, NO_PROJECT, Period, ViewState,
    clamp_custom_hours,
};
use std::collections::{BTreeMap, HashSet};
use tempfile::tempdir;

fn make_session(id: &str, source: &str, updated_at: f64) -> Session {
    let mut s = Session::new(id, source, "default", format!("/synthetic/{id}.jsonl"));
    s.updated_at = Some(updated_at);
    s.started_at = Some(updated_at - 600.0);
    s.status = Status::Idle;
    s
}

#[test]
fn model_normalize_and_validate_invariants() {
    let now = 1_750_000_000.0;
    let mut s = make_session("claude-code:default:s1", "Claude Code", now - 300.0);
    s.status = Status::Idle;
    s.cwd = Some("/workspace/convoylens".to_string());
    s.task_label = Some(format!("  {}  ", "a".repeat(95)));
    s.usage_buckets = Some(vec![
        UsageBucket(now - 35.0 * 86_400.0, 500), // expired (> 28d)
        UsageBucket(now - 600.0, 1_200),         // retained
    ]);
    s.input_tokens = Some(1_000);
    s.output_tokens = Some(250);
    s.cache_read_tokens = Some(700);
    s.cache_write_tokens = Some(100);

    s.normalize(now);

    assert_eq!(s.status, Status::Recent);
    assert_eq!(s.project.as_deref(), Some("convoylens"));
    let label = s.task_label.as_deref().unwrap();
    assert_eq!(label.chars().count(), 80);
    assert!(label.ends_with('…'));
    assert_eq!(s.usage_buckets.as_ref().unwrap().len(), 1);
    assert_eq!(s.own_total(), Some(1_250));
    assert_eq!(s.fresh_input(), Some(200));
    assert!(s.validate().is_empty());

    // Cross-source parent_id must fail validation
    s.parent_id = Some("codex:default:other".to_string());
    let problems = s.validate();
    assert_eq!(problems.len(), 1);
    assert!(problems[0].contains("parent_id"));

    // Missing output_tokens keeps own_total as None (never invents 0)
    s.output_tokens = None;
    assert_eq!(s.own_total(), None);
}

#[test]
fn project_derivation_collapses_worktrees_and_excludes_home_and_scratch() {
    use convoylens_core::model::derive_project_from_cwd;
    use std::path::Path;

    let home = Some(Path::new("/home/alice"));
    assert_eq!(derive_project_from_cwd("/home/alice", home), None);
    assert_eq!(derive_project_from_cwd("/home/alice/", home), None);
    assert_eq!(derive_project_from_cwd("/", home), None);
    assert_eq!(derive_project_from_cwd("/tmp/foo", home), None);
    assert_eq!(
        derive_project_from_cwd("/home/alice/.hermes/cache/scratch/neon-123/workspace", home),
        None
    );

    assert_eq!(
        derive_project_from_cwd("/home/alice/Projects/convoylens", home).as_deref(),
        Some("convoylens")
    );
    assert_eq!(
        derive_project_from_cwd(
            "/home/alice/Projects/sample-service/.claude/worktrees/feature-sync",
            home
        )
        .as_deref(),
        Some("sample-service")
    );
    assert_eq!(
        derive_project_from_cwd(
            "/home/alice/Projects/demo-workspace/.worktrees/plan-v1",
            home
        )
        .as_deref(),
        Some("demo-workspace")
    );
    assert_eq!(
        derive_project_from_cwd(
            "/home/alice/Projects/convoylens/.superpowers/sdd/2026-01-01-sample-plan",
            home
        )
        .as_deref(),
        Some("convoylens")
    );
    assert_eq!(
        derive_project_from_cwd("/home/alice/.codex/worktrees/85d4/demo-workspace", home)
            .as_deref(),
        Some("demo-workspace")
    );
}

#[test]
fn tree_breaks_cycles_deterministically() {
    let now = 1_750_000_000.0;
    let mut a = make_session("hermes:default:a", "Hermes", now - 10.0);
    let mut b = make_session("hermes:default:b", "Hermes", now - 20.0);
    let mut c = make_session("hermes:default:c", "Hermes", now - 30.0);
    a.parent_id = Some(c.id.clone());
    b.parent_id = Some(a.id.clone());
    c.parent_id = Some(b.id.clone());

    let tree = build_tree(
        &[b, c, a],
        &HashSet::new(),
        TreeOptions {
            group_by: GroupBy::None,
            bundle_cron: false,
            pin_running: false,
        },
    );
    // Smallest ID ("hermes:default:a") becomes the sole root after cycle break
    assert_eq!(tree.len(), 1);
    assert_eq!(tree[0].iid, "hermes:default:a");
    assert!(!tree[0].orphan);
    assert_eq!(tree[0].stats.sessions, 3);
}

#[test]
fn tree_collapses_deep_continuation_chain_iteratively() {
    let now = 1_750_000_000.0;
    let n = 1_500usize;
    let mut rows = Vec::with_capacity(n + 1);
    for i in 0..n {
        let mut s = make_session(
            &format!("hermes:default:seg-{i:04}"),
            "Hermes",
            now - ((n - i) as f64) * 10.0,
        );
        s.input_tokens = Some(100);
        s.output_tokens = Some(50);
        if i > 0 {
            s.parent_id = Some(format!("hermes:default:seg-{:04}", i - 1));
            s.relation = Some(Relation::Continuation);
        }
        if i == n - 2 {
            s.title = Some("Synthetic: Chain Title".to_string());
        }
        rows.push(s);
    }
    // Add a subagent under the last segment to confirm own_tokens vs subtree_tokens
    let mut sub = make_session("hermes:default:sub-1", "Hermes", now - 1.0);
    sub.parent_id = Some(format!("hermes:default:seg-{:04}", n - 1));
    sub.relation = Some(Relation::Subagent);
    sub.input_tokens = Some(1_000);
    sub.output_tokens = Some(500);
    sub.status = Status::Active;
    rows.push(sub);

    let tree = build_tree(
        &rows,
        &HashSet::new(),
        TreeOptions {
            group_by: GroupBy::Source,
            bundle_cron: true,
            pin_running: true,
        },
    );
    // Pinned because subagent of last segment is active
    assert_eq!(tree.len(), 1);
    assert_eq!(tree[0].kind, NodeKind::Group);
    assert_eq!(tree[0].key, RUNNING_KEY);
    let chain = &tree[0].children[0];
    assert_eq!(chain.kind, NodeKind::Chain);
    assert_eq!(chain.iid, "chain:hermes:default:seg-0000");
    assert_eq!(chain.title.as_deref(), Some("Synthetic: Chain Title"));
    assert_eq!(chain.children.len(), n);
    assert_eq!(chain.children[0].segment, Some((1, n)));
    assert_eq!(chain.children[n - 1].segment, Some((n, n)));
    // own_tokens excludes the subagent; subtree_tokens includes it
    assert_eq!(chain.stats.own_tokens, Some((n as u64) * 150));
    assert_eq!(chain.stats.subtree_tokens, Some((n as u64) * 150 + 1_500));
    assert_eq!(chain.stats.subagents, 1);
    assert_eq!(chain.stats.subagents_running, 1);
}

#[test]
fn tree_bundles_idle_crons_and_injective_project_iid() {
    assert_eq!(project_iid(""), "project:__none__");
    assert_eq!(project_iid("__none__"), "project:___none__");
    assert_eq!(project_iid("convoylens"), "project:convoylens");

    let now = 1_750_000_000.0;
    let mut rows = Vec::new();
    for i in 0..4 {
        let mut s = make_session(
            &format!("hermes:default:cron-{i}"),
            "Hermes",
            now - (i as f64) * 60.0,
        );
        s.channel = Some("cron".to_string());
        s.input_tokens = Some(100);
        s.output_tokens = Some(20);
        rows.push(s);
    }
    let tree = build_tree(&rows, &HashSet::new(), TreeOptions::default());
    assert_eq!(tree.len(), 1);
    assert_eq!(tree[0].kind, NodeKind::Bundle);
    assert_eq!(tree[0].key, "cron");
    assert_eq!(tree[0].children.len(), 4);
    assert_eq!(tree[0].stats.own_tokens, Some(480));
}

#[test]
fn filters_facets_and_ancestors_work_in_single_pass() {
    let now = 1_750_000_000.0;
    let mut parent = make_session("claude-code:default:root", "Claude Code", now - 200_000.0);
    parent.project = Some("convoylens".to_string());
    parent.model = Some("claude-sonnet-4.5".to_string());

    let mut child = make_session("claude-code:default:child", "Claude Code", now - 300.0);
    child.parent_id = Some(parent.id.clone());
    child.relation = Some(Relation::Subagent);
    child.project = Some("convoylens".to_string());
    child.model = Some("claude-haiku-4.5".to_string());
    child.title = Some("Synthetic: Find Bottleneck".to_string());

    let mut other = make_session("codex:default:c1", "Codex", now - 400.0);
    other.model = Some("gpt-5".to_string());

    let all = vec![parent.clone(), child.clone(), other.clone()];
    let state = ViewState {
        period: Period::Day24h,
        source: "Claude Code".to_string(),
        ..ViewState::default()
    };

    let filtered = filter_rows(&all, &state, now);
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].id, child.id);

    // Self-excluding facet count for `source` still sees Codex in 24h!
    let facets = facet_counts(&all, &state, now);
    assert_eq!(facets.source.get("Claude Code"), Some(&1));
    assert_eq!(facets.source.get("Codex"), Some(&1));
    assert_eq!(facets.source.get("all"), Some(&2));
    assert_eq!(facets.project.len(), 1);
    assert_eq!(facets.project[0].name, "convoylens");

    // Ancestor resolution brings back `parent` as context-only
    let (shown, ctx) = with_ancestors(&filtered, &all);
    assert_eq!(shown.len(), 2);
    assert!(ctx.contains(&parent.id));
    assert!(!ctx.contains(&child.id));

    // Outside-period search hit counter
    let search_state = ViewState {
        period: Period::Day24h,
        search: "root".to_string(),
        ..ViewState::default()
    };
    assert_eq!(outside_period_hits(&all, &search_state, now), 1);

    // NO_PROJECT facet filtering
    let no_proj_state = ViewState {
        period: Period::All,
        project: Some(NO_PROJECT.to_string()),
        ..ViewState::default()
    };
    let no_proj_rows = filter_rows(&all, &no_proj_state, now);
    assert_eq!(no_proj_rows.len(), 1);
    assert_eq!(no_proj_rows[0].id, other.id);
}

#[test]
fn usage_cost_dedup_and_time_series() {
    let now = 1_750_000_000.0;
    let mut parent = make_session("claude-code:default:p1", "Claude Code", now - 60.0);
    parent.input_tokens = Some(1_000);
    parent.output_tokens = Some(200);
    parent.cache_read_tokens = Some(600);
    parent.cache_write_tokens = Some(100);
    parent.cost_usd = Some(1.50);
    parent.cost_scope = Some(CostScope::Tree);
    parent.usage_buckets = Some(vec![UsageBucket(now - 300.0, 1_200)]);

    let mut sub = make_session("claude-code:default:s1", "Claude Code", now - 30.0);
    sub.parent_id = Some(parent.id.clone());
    sub.input_tokens = Some(500);
    sub.output_tokens = Some(100);
    sub.cache_read_tokens = Some(200);
    sub.cache_write_tokens = Some(0);
    sub.cost_usd = Some(0.50);
    sub.cost_scope = Some(CostScope::Tree);

    let rows = vec![parent.clone(), sub.clone()];
    let b = breakdown(&rows);
    assert_eq!(b.fresh_input, 600); // (1000-600-100) + (500-200-0)
    assert_eq!(b.cache_read, 800);
    assert_eq!(b.cache_write, 100);
    assert_eq!(b.output, 300);
    assert_eq!(b.total, 1_800);

    // Tree-scoped child cost must NOT double-count when parent is present
    let c = cost_total(&rows);
    assert_eq!(c.rows_with_cost, 1);
    assert!((c.total_usd.unwrap() - 1.50).abs() < 1e-9);

    // Hourly bars, bucket coverage, burn rate, daily series, heatmap
    let bars = hourly_tokens(&rows, now, 24);
    assert_eq!(bars.len(), 24);
    assert_eq!(bars[23], 1_200);
    assert_eq!(bucket_coverage(&rows), (1, 2));
    assert!((burn_rate(&parent, now, 900.0).unwrap() - 80.0).abs() < 1e-9);
    assert_eq!(burn_rate(&sub, now, 900.0), None);

    let daily = daily_series(&rows, 7, now);
    assert_eq!(daily.days.len(), 7);
    assert!(
        daily
            .attributed_sources
            .contains(&"Claude Code".to_string())
    );
    let hm = heatmap(&rows, 28, now);
    // parent has 1200 in usage_buckets + sub (no buckets) falls back with 600 = 1800 total
    assert_eq!(hm.total_tokens, 1_800);
    assert!(hm.attributed_sources.contains(&"Claude Code".to_string()));
}

#[test]
fn pricing_decimal_precision_and_strict_guards() {
    assert_eq!(
        normalize_model("claude-opus-4-7-20260101[200k]"),
        "claude-opus-4.7"
    );
    assert_eq!(normalize_model("claude-sonnet-4-5"), "claude-sonnet-4.5");
    assert_eq!(normalize_model("gpt-5[1m]"), "gpt-5");

    let mut models = BTreeMap::new();
    models.insert(
        "anthropic/claude-opus-4.7".to_string(),
        CatalogModel {
            pricing: ModelPricing {
                prompt: Some("0.000015".to_string()),
                completion: Some("0.000075".to_string()),
                input_cache_read: Some("0.0000015".to_string()),
                input_cache_write: Some("0.00001875".to_string()),
                request: Some("0".to_string()),
            },
            context_length: Some(200_000),
        },
    );
    let catalog = PriceCatalog {
        path: Some(tempdir().unwrap().path().join("prices.json")),
        data: CatalogData {
            fetched_at: Some(1_750_000_000.0),
            models,
        },
        aliases: BTreeMap::new(),
    };

    let mut s = make_session("claude-code:default:p", "Claude Code", 1_750_000_000.0);
    s.model = Some("claude-opus-4-7-20260101".to_string());
    s.input_tokens = Some(10_000);
    s.cache_read_tokens = Some(6_000);
    s.cache_write_tokens = Some(1_000);
    s.output_tokens = Some(2_000);
    // fresh = 3000 * 0.000015 = 0.045
    // cache_read = 6000 * 0.0000015 = 0.009
    // cache_write = 1000 * 0.00001875 = 0.01875
    // output = 2000 * 0.000075 = 0.150
    // total = 0.22275
    let est = catalog.estimate_session(&s).unwrap();
    assert!((est - 0.22275).abs() < 1e-10);

    // Partial model_usage ledger must return None (never advertise partial price as full)
    s.model_usage = Some(vec![ModelUsage {
        model: "claude-opus-4.7".to_string(),
        input_tokens: Some(5_000),
        output_tokens: Some(2_000),
        cache_read_tokens: Some(6_000),
        cache_write_tokens: Some(1_000),
        ..ModelUsage::default()
    }]);
    assert_eq!(catalog.estimate_session(&s), None);

    // Unknown cache split returns None
    s.model_usage = None;
    s.cache_read_tokens = None;
    assert_eq!(catalog.estimate_session(&s), None);
}

#[test]
fn links_health_settings_and_safe_export() {
    let now = 1_750_000_000.0;
    let mut t3 = make_session(&prefixed_id("T3 Code", "proj", "t1"), "T3 Code", now - 10.0);
    let mut grok = make_session(&prefixed_id("Grok", "default", "g1"), "Grok", now - 20.0);
    grok.title = Some("=CMD|' /C calc'!A0".to_string());
    grok.task_label = Some("Sensitive subagent task".to_string());
    t3.links = Some(vec![
        SessionLink {
            kind: "wraps".to_string(),
            id: grok.id.clone(),
        },
        SessionLink {
            kind: "wraps".to_string(),
            id: "grok:default:missing".to_string(),
        },
    ]);

    let idx = link_index(&[t3.clone(), grok.clone()]);
    assert_eq!(idx[&t3.id].len(), 1);
    assert_eq!(idx[&t3.id][0].kind, "wraps");
    assert_eq!(idx[&grok.id][0].kind, "wrapped_by");
    assert_eq!(idx[&grok.id][0].target_id, t3.id);

    // Health report
    let snap = CollectionSnapshot {
        collected_at: now,
        sessions: vec![t3.clone(), grok.clone()],
        warnings: vec![],
        timings_ms: BTreeMap::new(),
        adapters: vec![AdapterDiscovery {
            id: "grok".into(),
            display_name: "Grok".into(),
            accent_color: "#c08cf0".into(),
            detected: true,
            session_count: 1,
            duration_ms: 4.2,
            detail: None,
            locations: vec![],
            stores: vec![],
        }],
        total_duration_ms: 6.5,
        fingerprint: 42,
        discovery_revision: 0,
    };
    let h = source_health(&snap);
    assert_eq!(h.len(), 2);
    let report = doctor_report(&snap, &environment_notes(None));
    assert!(report.contains("Grok"));
    assert!(report.contains("Price catalog: not loaded"));

    // Settings round-trip + unknown field preservation
    let dir = tempdir().unwrap();
    let settings_path = dir.path().join("settings.json");
    let mut settings = AppSettings {
        compact: true,
        ..AppSettings::default()
    };
    settings
        .extra
        .insert("future_flag".into(), serde_json::json!(true));
    save_settings(&settings, Some(&settings_path)).unwrap();
    let reloaded = load_settings(Some(&settings_path));
    assert!(reloaded.compact);
    assert_eq!(
        reloaded.extra.get("future_flag"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(clamp_ui_scale(f64::NAN), 1.0);
    assert_eq!(clamp_ui_scale(5.0), 2.0);

    // CSV formula escaping & task_label redaction
    let csv_path = dir.path().join("export.csv");
    let n = export_rows(&[grok.clone()], &csv_path, ExportFormat::Csv, false).unwrap();
    assert_eq!(n, 1);
    let csv_text = std::fs::read_to_string(&csv_path).unwrap();
    assert!(csv_text.contains("'=CMD"));
    assert!(!csv_text.contains("Sensitive subagent task"));

    let json_path = dir.path().join("export.json");
    let n = export_rows(&[grok], &json_path, ExportFormat::Json, true).unwrap();
    assert_eq!(n, 1);
    let json_text = std::fs::read_to_string(&json_path).unwrap();
    assert!(json_text.contains("Sensitive subagent task"));
}

#[test]
fn honest_breakdown_cost_dedup_and_invariants() {
    let now = 1_750_000_000.0;

    // 1. Breakdown never fabricates 0.0 cache_fraction when cache_split is missing
    let mut no_cache = make_session("codex:default:nc", "Codex", now - 60.0);
    no_cache.input_tokens = Some(1_000);
    no_cache.output_tokens = Some(500);
    let b_nc = breakdown(&[no_cache.clone()]);
    assert_eq!(b_nc.measurable, 1);
    assert_eq!(b_nc.cache_measurable, 0);
    assert_eq!(b_nc.unclassified_input, 1_000);
    assert_eq!(b_nc.output, 500);
    assert_eq!(b_nc.total, 1_500);
    assert_eq!(b_nc.cache_share, None);
    assert_eq!(b_nc.cache_fraction, None);

    // Mixed cache-aware + cache-unaware rows keep algebraic consistency
    let mut with_cache = make_session("claude-code:default:wc", "Claude Code", now - 30.0);
    with_cache.input_tokens = Some(1_000);
    with_cache.output_tokens = Some(500);
    with_cache.cache_read_tokens = Some(600);
    with_cache.cache_write_tokens = Some(100);
    let b_mix = breakdown(&[no_cache, with_cache]);
    assert_eq!(b_mix.measurable, 2);
    assert_eq!(b_mix.cache_measurable, 1);
    assert_eq!(
        b_mix.fresh_input
            + b_mix.cache_read
            + b_mix.cache_write
            + b_mix.unclassified_input
            + b_mix.output,
        b_mix.total
    );
    // cache_fraction computed strictly over the 1 cache_measurable session: (600+100)/(300+700+500) = 700/1500
    assert!((b_mix.cache_fraction.unwrap() - (700.0 / 1500.0)).abs() < 1e-9);
    assert!((b_mix.cache_share.unwrap() - (600.0 / 1500.0)).abs() < 1e-9);

    // 2. Session::fresh_input & validate reject cache > input and self-parent
    let mut bad = make_session("claude-code:default:bad", "Claude Code", now - 10.0);
    bad.input_tokens = Some(100);
    bad.cache_read_tokens = Some(80);
    bad.cache_write_tokens = Some(50);
    bad.parent_id = Some(bad.id.clone());
    assert_eq!(bad.fresh_input(), None);
    let probs = bad.validate();
    assert!(probs.iter().any(|p| p.contains("exceed input_tokens")));
    assert!(probs.iter().any(|p| p.contains("references self")));

    // 3. cost_total: parent Tree + child Own, parent cost None, filtered middle via root_id, cycles, negative
    let mut root = make_session("claude-code:default:root", "Claude Code", now - 100.0);
    root.cost_usd = Some(2.00);
    root.cost_scope = Some(CostScope::Tree);

    let mut child_own = make_session("claude-code:default:c1", "Claude Code", now - 50.0);
    child_own.parent_id = Some(root.id.clone());
    child_own.cost_usd = Some(0.40);
    child_own.cost_scope = Some(CostScope::Own);

    let mut grandchild = make_session("claude-code:default:gc1", "Claude Code", now - 20.0);
    grandchild.parent_id = Some("claude-code:default:filtered-mid".to_string());
    grandchild.root_id = Some(root.id.clone());
    grandchild.cost_usd = Some(0.30);
    grandchild.cost_scope = Some(CostScope::Tree);

    let mut parent_no_cost = make_session("claude-code:default:pnc", "Claude Code", now - 80.0);
    parent_no_cost.cost_usd = None;
    parent_no_cost.cost_scope = Some(CostScope::Tree);

    let mut child_of_pnc = make_session("claude-code:default:cpnc", "Claude Code", now - 40.0);
    child_of_pnc.parent_id = Some(parent_no_cost.id.clone());
    child_of_pnc.cost_usd = Some(0.25);
    child_of_pnc.cost_scope = Some(CostScope::Tree);

    let mut neg = make_session("claude-code:default:neg", "Claude Code", now - 10.0);
    neg.cost_usd = Some(-5.0);

    let summary = cost_total(&[
        root,
        child_own,
        grandchild,
        parent_no_cost,
        child_of_pnc,
        neg,
    ]);
    assert_eq!(summary.rows_with_cost, 2);
    assert!((summary.total_usd.unwrap() - 2.25).abs() < 1e-9);

    // Cycles must not drop all costs
    let mut cyc_a = make_session("claude-code:default:ca", "Claude Code", now - 10.0);
    let mut cyc_b = make_session("claude-code:default:cb", "Claude Code", now - 10.0);
    cyc_a.parent_id = Some(cyc_b.id.clone());
    cyc_b.parent_id = Some(cyc_a.id.clone());
    cyc_a.cost_usd = Some(1.0);
    cyc_b.cost_usd = Some(2.0);
    cyc_a.cost_scope = Some(CostScope::Tree);
    cyc_b.cost_scope = Some(CostScope::Tree);
    let cyc_cost = cost_total(&[cyc_a, cyc_b]);
    assert_eq!(cyc_cost.rows_with_cost, 1);
    assert!((cyc_cost.total_usd.unwrap() - 1.0).abs() < 1e-9);
}

#[test]
fn pricing_edge_cases_checked_decimal_and_missing_cache_write() {
    assert_eq!(
        normalize_model("claude-sonnet-4-20250514"),
        "claude-sonnet-4"
    );
    assert_eq!(
        normalize_model("claude-3-5-sonnet-20241022"),
        "claude-3.5-sonnet"
    );
    assert_eq!(
        normalize_model("anthropic/claude-sonnet-4-5-20250929"),
        "anthropic/claude-sonnet-4.5"
    );

    let mut models = BTreeMap::new();
    // OpenAI-style model with NO input_cache_write fee
    models.insert(
        "openai/gpt-5".to_string(),
        CatalogModel {
            pricing: ModelPricing {
                prompt: Some("0.00001".to_string()),
                completion: Some("0.00003".to_string()),
                input_cache_read: Some("0.0000025".to_string()),
                input_cache_write: None,
                request: None,
            },
            context_length: Some(400_000),
        },
    );
    // Extreme pricing rate to verify checked Decimal overflow never panics
    models.insert(
        "test/huge".to_string(),
        CatalogModel {
            pricing: ModelPricing {
                prompt: Some("999999999999999999999999".to_string()),
                completion: Some("1".to_string()),
                input_cache_read: Some("0".to_string()),
                input_cache_write: Some("0".to_string()),
                request: None,
            },
            context_length: None,
        },
    );
    let mut aliases = BTreeMap::new();
    aliases.insert("gpt-5-alias".to_string(), "openai/gpt-5".to_string());

    let catalog = PriceCatalog {
        path: None,
        data: CatalogData {
            fetched_at: Some(1_750_000_000.0),
            models,
        },
        aliases,
    };

    assert_eq!(
        catalog.context_length_for(Some("gpt-5-alias[1m]")),
        Some(400_000)
    );

    // Missing cache_write_tokens (None) is accepted on models without cache-write pricing
    let mut s = make_session("codex:default:c1", "Codex", 1_750_000_000.0);
    s.model = Some("gpt-5-alias[1m]".to_string());
    s.input_tokens = Some(10_000);
    s.cache_read_tokens = Some(4_000);
    s.cache_write_tokens = None;
    s.output_tokens = Some(1_000);
    // fresh 6000 * 0.00001 (0.06) + cr 4000 * 0.0000025 (0.01) + out 1000 * 0.00003 (0.03) = 0.10
    let est = catalog.estimate_session(&s).unwrap();
    assert!((est - 0.10).abs() < 1e-10);

    // Overflow returns None cleanly instead of panicking
    let mut huge = make_session("codex:default:huge", "Codex", 1_750_000_000.0);
    huge.model = Some("test/huge".to_string());
    huge.input_tokens = Some(u64::MAX);
    huge.cache_read_tokens = Some(0);
    huge.cache_write_tokens = Some(0);
    huge.output_tokens = Some(100);
    assert_eq!(catalog.estimate_session(&huge), None);
}

#[test]
fn settings_resilience_csv_hardening_and_filters_edge_cases() {
    let dir = tempdir().unwrap();
    let settings_path = dir.path().join("settings.json");

    // Saving NaN ui_scale clamps cleanly so reloading never wipes settings
    let mut bad_scale = AppSettings {
        compact: true,
        ui_scale: f64::NAN,
        ..AppSettings::default()
    };
    bad_scale
        .model_aliases
        .insert("my-model".into(), "openai/gpt-5".into());
    save_settings(&bad_scale, Some(&settings_path)).unwrap();
    let reloaded = load_settings(Some(&settings_path));
    assert!(reloaded.compact);
    assert_eq!(reloaded.ui_scale, 1.0);
    assert_eq!(
        reloaded.model_aliases.get("my-model").map(String::as_str),
        Some("openai/gpt-5")
    );

    // Partial schema corruption (future enum value in view.period) keeps other settings intact
    std::fs::write(
        &settings_path,
        r#"{"view":{"period":"future_30d"},"compact":true,"ui_scale":1.25,"custom_key":42}"#,
    )
    .unwrap();
    let resilient = load_settings(Some(&settings_path));
    assert!(resilient.compact);
    assert_eq!(resilient.ui_scale, 1.25);
    assert_eq!(
        resilient.extra.get("custom_key"),
        Some(&serde_json::json!(42))
    );

    // CSV formula bypass payloads (leading whitespace / newline)
    let mut sess = make_session("grok:default:csv", "Grok", 1_750_000_000.0);
    sess.title = Some("  =HYPERLINK(\"http://x\",\"y\")".to_string());
    sess.project = Some("\n+1+1".to_string());
    let csv_path = dir.path().join("safe.csv");
    export_rows(&[sess], &csv_path, ExportFormat::Csv, false).unwrap();
    let csv_txt = std::fs::read_to_string(&csv_path).unwrap();
    assert!(csv_txt.contains("'  =HYPERLINK"));
    assert!(csv_txt.contains("'\n+1+1"));

    // Mixed-model session matches model filter & Unicode search
    let mut mixed = make_session("claude-code:default:mix", "Claude Code", 1_750_000_000.0);
    mixed.title = Some("Übersicht Refactor".to_string());
    mixed.model = Some("claude-haiku-4-5".to_string());
    mixed.model_usage = Some(vec![ModelUsage {
        model: "claude-opus-4-7".to_string(),
        input_tokens: Some(1_000),
        output_tokens: Some(200),
        ..ModelUsage::default()
    }]);
    let st = ViewState {
        period: Period::All,
        model: Some("claude-opus-4-7".to_string()),
        search: "übersicht".to_string(),
        ..ViewState::default()
    };
    let hits = filter_rows(&[mixed], &st, 1_750_000_000.0);
    assert_eq!(hits.len(), 1);

    // Pruned empty usage_buckets (Some([])) must NOT dump lifetime tokens onto updated_at
    let now = 1_750_000_000.0;
    let mut old_buckets = make_session("claude-code:default:oldb", "Claude Code", now - 60.0);
    old_buckets.input_tokens = Some(50_000);
    old_buckets.output_tokens = Some(5_000);
    old_buckets.usage_buckets = Some(vec![UsageBucket(now - 40.0 * 86_400.0, 55_000)]);
    old_buckets.normalize(now);
    assert!(old_buckets.usage_buckets.as_ref().unwrap().is_empty());
    let hm = heatmap(&[old_buckets.clone()], 28, now);
    assert_eq!(hm.total_tokens, 0);
    assert_eq!(heatmap(&[old_buckets], 0, now).total_tokens, 0);

    // burn_rate guards NaN / <=0 / future buckets
    let mut br = make_session("claude-code:default:br", "Claude Code", now);
    br.usage_buckets = Some(vec![
        UsageBucket(now - 60.0, 300),
        UsageBucket(now + 10_000.0, 999_999),
    ]);
    assert_eq!(burn_rate(&br, now, f64::NAN), None);
    assert_eq!(burn_rate(&br, now, 0.0), None);
    assert!((burn_rate(&br, now, 900.0).unwrap() - 20.0).abs() < 1e-9);

    // Windows drive / Users & bare worktree project derivation
    use convoylens_core::model::derive_project_from_cwd;
    assert_eq!(derive_project_from_cwd("C:\\", None), None);
    assert_eq!(derive_project_from_cwd("C:\\Users\\Alice", None), None);
    assert_eq!(
        derive_project_from_cwd("/home/alice/Projects/app/.worktrees", None).as_deref(),
        Some("app")
    );
}

// ---------------------------------------------------------------------------------------------
// Data paths (synthetic temp directories only)
// ---------------------------------------------------------------------------------------------

#[test]
fn paths_resolution_precedence_overrides_and_legacy_fallback() {
    use convoylens_core::paths::{
        APP_DIR_NAME, CACHE_FILENAME, DataDirResolution, PRICE_CATALOG_FILENAME, SETTINGS_FILENAME,
        cache_path_in, data_dir_for_home, price_catalog_path_in, resolve_data_dir_with,
        settings_path_in,
    };
    use std::ffi::OsStr;

    assert_eq!(APP_DIR_NAME, "convoylens");
    assert_eq!(SETTINGS_FILENAME, "settings.json");
    assert_eq!(CACHE_FILENAME, "cache.db");
    assert_eq!(PRICE_CATALOG_FILENAME, "openrouter-prices.json");

    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let user_home = root.join("home");
    let os_local = root.join("os-local");
    let custom_home = root.join("isolated");
    std::fs::create_dir_all(&user_home).unwrap();
    std::fs::create_dir_all(&custom_home).unwrap();

    // Priority 1: CONVOYLENS_DATA_DIR wins over everything when valid.
    let explicit = root.join("explicit-data");
    assert_eq!(
        resolve_data_dir_with(
            Some(explicit.as_os_str()),
            Some(&custom_home),
            Some(&os_local),
            Some(&user_home)
        ),
        DataDirResolution::Resolved(explicit.clone())
    );
    // Relative override -> InvalidOverride (never a silent fallback to the real home).
    assert!(matches!(
        resolve_data_dir_with(
            Some(OsStr::new("relative/data")),
            None,
            Some(&os_local),
            Some(&user_home)
        ),
        DataDirResolution::InvalidOverride(_)
    ));
    // Regular file as override -> InvalidOverride.
    let file_override = root.join("not-a-dir");
    std::fs::write(&file_override, b"synthetic").unwrap();
    assert!(matches!(
        resolve_data_dir_with(
            Some(file_override.as_os_str()),
            None,
            Some(&os_local),
            Some(&user_home)
        ),
        DataDirResolution::InvalidOverride(_)
    ));
    // Empty override is treated as unset.
    assert_eq!(
        resolve_data_dir_with(
            Some(OsStr::new("")),
            None,
            Some(&os_local),
            Some(&user_home)
        ),
        DataDirResolution::Resolved(os_local.join("convoylens"))
    );

    // Priority 2: isolated home.
    let isolated = custom_home.join("Data").join("convoylens");
    assert_eq!(
        resolve_data_dir_with(None, Some(&custom_home), Some(&os_local), Some(&user_home)),
        DataDirResolution::Resolved(isolated.clone())
    );
    assert_eq!(data_dir_for_home(&custom_home).unwrap(), isolated);
    assert!(matches!(
        resolve_data_dir_with(
            None,
            Some(std::path::Path::new("relative-home")),
            Some(&os_local),
            Some(&user_home)
        ),
        DataDirResolution::InvalidOverride(_)
    ));

    // Priority 3: OS default. A `~/Data/convoylens` folder in the real home is never used.
    let os_dir = os_local.join("convoylens");
    let home_data = user_home.join("Data").join("convoylens");
    assert_eq!(
        resolve_data_dir_with(None, None, Some(&os_local), Some(&user_home)),
        DataDirResolution::Resolved(os_dir.clone())
    );
    std::fs::create_dir_all(&home_data).unwrap();
    std::fs::write(home_data.join("settings.json"), b"{}").unwrap();
    assert_eq!(
        resolve_data_dir_with(None, None, Some(&os_local), Some(&user_home)),
        DataDirResolution::Resolved(os_dir.clone())
    );

    // XDG-style fallback when no OS data dir is known, and Unavailable without any home.
    assert_eq!(
        resolve_data_dir_with(None, None, None, Some(&user_home)),
        DataDirResolution::Resolved(user_home.join(".local").join("share").join("convoylens"))
    );
    assert_eq!(
        resolve_data_dir_with(None, None, None, None),
        DataDirResolution::Unavailable
    );

    // Path helpers
    assert_eq!(settings_path_in(&os_dir), os_dir.join("settings.json"));
    assert_eq!(cache_path_in(&os_dir), os_dir.join("cache.db"));
    assert_eq!(
        price_catalog_path_in(&os_dir),
        os_dir.join("openrouter-prices.json")
    );
}

#[cfg(unix)]
#[test]
fn paths_reject_symlinks_for_overrides_and_isolated_home() {
    use convoylens_core::paths::{DataDirResolution, ensure_safe_dir, resolve_data_dir_with};
    use std::os::unix::fs::{PermissionsExt, symlink};

    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let real = root.join("real-dir");
    std::fs::create_dir_all(&real).unwrap();

    // Symlinked CONVOYLENS_DATA_DIR -> InvalidOverride
    let link = root.join("link-dir");
    symlink(&real, &link).unwrap();
    assert!(matches!(
        resolve_data_dir_with(Some(link.as_os_str()), None, None, None),
        DataDirResolution::InvalidOverride(_)
    ));

    // Isolated home whose Data/convoylens is a symlink -> InvalidOverride
    let iso = root.join("iso-home");
    std::fs::create_dir_all(iso.join("Data")).unwrap();
    symlink(&real, iso.join("Data").join("convoylens")).unwrap();
    assert!(matches!(
        resolve_data_dir_with(None, Some(&iso), None, None),
        DataDirResolution::InvalidOverride(_)
    ));
    // Symlinked isolated home itself -> InvalidOverride
    let iso_link = root.join("iso-link");
    symlink(&real, &iso_link).unwrap();
    assert!(matches!(
        resolve_data_dir_with(None, Some(&iso_link), None, None),
        DataDirResolution::InvalidOverride(_)
    ));

    // ensure_safe_dir: creates leaf with 0o700, rejects symlinks and regular files
    let fresh = root.join("fresh").join("convoylens");
    ensure_safe_dir(&fresh).unwrap();
    let mode = std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    assert!(ensure_safe_dir(&link).is_err());
    let file = root.join("plain-file");
    std::fs::write(&file, b"x").unwrap();
    assert!(ensure_safe_dir(&file).is_err());
    assert_eq!(std::fs::read(&file).unwrap(), b"x");
}

// ---------------------------------------------------------------------------------------------
// CONVOYLENS_DATA_DIR vs. monitored agent roots
// ---------------------------------------------------------------------------------------------

#[test]
fn data_dir_override_rejects_monitored_roots_home_and_ancestors() {
    use convoylens_core::paths::{
        DataDirResolution, conflicts_with_monitored_roots, monitored_agent_roots,
        resolve_data_dir_with,
    };
    let tmp = tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::write(
        home.join(".claude").join("settings.json"),
        b"{\"synthetic\":1}",
    )
    .unwrap();
    let os_local = tmp.path().join("os-local");

    let resolve = |raw: &std::path::Path| {
        resolve_data_dir_with(Some(raw.as_os_str()), None, Some(&os_local), Some(&home))
    };
    let rejected = [
        home.join(".claude"),
        home.clone(),
        home.join(".config").join("Cursor").join("User"),
        home.join(".claude").join("projects").join("deep"),
        home.join(".local").join("share").join("opencode"),
        home.join(".claude.json"),
        home.join(".codex").join("..").join(".claude"),
        tmp.path().to_path_buf(),
        std::path::PathBuf::from("/"),
    ];
    for candidate in &rejected {
        assert!(
            matches!(resolve(candidate), DataDirResolution::InvalidOverride(_)),
            "must reject {}",
            candidate.display()
        );
    }

    // A neutral sibling location is accepted.
    let ok = tmp.path().join("convoylens-data");
    assert_eq!(resolve(&ok), DataDirResolution::Resolved(ok.clone()));
    // `..` cannot be used to sneak a sibling-looking path into a monitored root.
    let roots = monitored_agent_roots(&home);
    assert!(conflicts_with_monitored_roots(
        &home.join("Data").join("..").join(".gemini").join("x"),
        &roots
    ));
    assert!(!conflicts_with_monitored_roots(
        &home.join("Data").join("convoylens"),
        &roots
    ));

    // An isolated custom home's agent roots are protected as well.
    let iso = tmp.path().join("iso-home");
    std::fs::create_dir_all(&iso).unwrap();
    assert!(matches!(
        resolve_data_dir_with(
            Some(iso.join(".hermes").as_os_str()),
            Some(&iso),
            Some(&os_local),
            Some(&home)
        ),
        DataDirResolution::InvalidOverride(_)
    ));

    // Claude's settings were never read into or written by the resolver.
    assert_eq!(
        std::fs::read(home.join(".claude").join("settings.json")).unwrap(),
        b"{\"synthetic\":1}"
    );
    assert!(!os_local.exists());
}

#[cfg(unix)]
#[test]
fn data_dir_override_rejects_symlink_in_ancestor() {
    use convoylens_core::paths::{DataDirResolution, has_symlink_component, resolve_data_dir_with};
    use std::os::unix::fs::symlink;

    let tmp = tempdir().unwrap();
    let real = tmp.path().join("real-parent");
    std::fs::create_dir_all(real.join("convoylens")).unwrap();
    let link_parent = tmp.path().join("link-parent");
    symlink(&real, &link_parent).unwrap();

    // Leaf is a real directory, but an ancestor is a symlink.
    let via_link = link_parent.join("convoylens");
    assert!(has_symlink_component(&via_link));
    assert!(matches!(
        resolve_data_dir_with(Some(via_link.as_os_str()), None, None, None),
        DataDirResolution::InvalidOverride(_)
    ));
    // Not-yet-existing leaf below a symlinked ancestor is rejected too.
    let missing = link_parent.join("new").join("convoylens");
    assert!(matches!(
        resolve_data_dir_with(Some(missing.as_os_str()), None, None, None),
        DataDirResolution::InvalidOverride(_)
    ));
    assert!(!real.join("new").exists());

    // Isolated home below a symlinked ancestor -> InvalidOverride
    std::fs::create_dir_all(real.join("iso")).unwrap();
    assert!(matches!(
        resolve_data_dir_with(None, Some(&link_parent.join("iso")), None, None),
        DataDirResolution::InvalidOverride(_)
    ));

    // The same path without the symlink is fine.
    let direct = real.join("convoylens");
    assert!(!has_symlink_component(&direct));
    assert_eq!(
        resolve_data_dir_with(Some(direct.as_os_str()), None, None, None),
        DataDirResolution::Resolved(direct)
    );
}

#[test]
fn source_health_detail_redacts_absolute_home_paths() {
    use convoylens_core::health::source_health_with_home;
    let home = std::path::Path::new("/home/synthetic-user");
    let snap = CollectionSnapshot {
        collected_at: 1_750_000_000.0,
        sessions: vec![],
        warnings: vec![],
        timings_ms: BTreeMap::new(),
        adapters: vec![AdapterDiscovery {
            id: "aider".into(),
            display_name: "Aider".into(),
            accent_color: "#14b014".into(),
            detected: true,
            session_count: 0,
            duration_ms: 1.0,
            detail: Some("/home/synthetic-user/.aider.analytics.jsonl".into()),
            locations: vec![],
            stores: vec![],
        }],
        total_duration_ms: 1.0,
        fingerprint: 7,
        discovery_revision: 0,
    };
    let health = source_health_with_home(&snap, Some(home));
    assert_eq!(health.len(), 1);
    assert_eq!(
        health[0].detail.as_deref(),
        Some("~/.aider.analytics.jsonl")
    );
    let report = doctor_report_with_home(&snap, &[], Some(home));
    assert!(!report.contains("/home/synthetic-user"));
}

// ---------------------------------------------------------------------------------------------
// Export write boundary
// ---------------------------------------------------------------------------------------------

#[test]
fn export_guarded_rejects_monitored_roots_and_directories() {
    let tmp = tempdir().unwrap();
    let home = tmp.path().join("home");
    let monitored = home.join(".claude");
    std::fs::create_dir_all(monitored.join("projects")).unwrap();
    let forbidden = vec![monitored.clone(), home.join(".codex")];

    let row = make_session("claude-code:default:exp", "Claude Code", 1_750_000_000.0);

    // Inside an existing monitored root
    let inside = monitored.join("projects").join("export.csv");
    let err = export_rows_guarded(
        std::slice::from_ref(&row),
        &inside,
        ExportFormat::Csv,
        false,
        &forbidden,
    )
    .unwrap_err();
    assert!(matches!(err, ExportError::UnsafeTarget(_)));
    assert!(!inside.exists());

    // Inside a not-yet-existing monitored root (and nested missing dirs)
    let missing = home.join(".codex").join("sessions").join("x.json");
    assert!(validate_export_target(&missing, &forbidden).is_err());
    assert!(!home.join(".codex").exists());

    // Non-canonical path that resolves into the monitored root
    let sneaky = home
        .join("Documents")
        .join("..")
        .join(".claude")
        .join("e.csv");
    std::fs::create_dir_all(home.join("Documents")).unwrap();
    assert!(validate_export_target(&sneaky, &forbidden).is_err());

    // Directory as target
    assert!(validate_export_target(&home, &[]).is_err());

    // Allowed location outside monitored roots
    let ok = home.join("exports").join("view.json");
    let n = export_rows_guarded(&[row], &ok, ExportFormat::Json, false, &forbidden).unwrap();
    assert_eq!(n, 1);
    assert!(ok.is_file());
}

#[cfg(unix)]
#[test]
fn export_rejects_symlink_target_and_parent_and_sets_private_mode() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let row = make_session("grok:default:sym", "Grok", 1_750_000_000.0);

    // Symlink as target: rejected, link target untouched
    let victim = root.join("victim.txt");
    std::fs::write(&victim, b"SYNTHETIC-ORIGINAL").unwrap();
    let link = root.join("export.csv");
    symlink(&victim, &link).unwrap();
    let err = export_rows(std::slice::from_ref(&row), &link, ExportFormat::Csv, false).unwrap_err();
    assert!(matches!(err, ExportError::UnsafeTarget(_)));
    assert_eq!(std::fs::read(&victim).unwrap(), b"SYNTHETIC-ORIGINAL");
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );

    // Symlinked parent directory: rejected, nothing written into the real directory
    let real_dir = root.join("real-dir");
    std::fs::create_dir_all(&real_dir).unwrap();
    let link_dir = root.join("link-dir");
    symlink(&real_dir, &link_dir).unwrap();
    let err = export_rows(
        std::slice::from_ref(&row),
        &link_dir.join("out.json"),
        ExportFormat::Json,
        false,
    )
    .unwrap_err();
    assert!(matches!(err, ExportError::UnsafeTarget(_)));
    assert_eq!(std::fs::read_dir(&real_dir).unwrap().count(), 0);

    // Regular export is private (0o600)
    let out = root.join("private.csv");
    export_rows(&[row], &out, ExportFormat::Csv, false).unwrap();
    let mode = std::fs::metadata(&out).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

// ---------------------------------------------------------------------------------------------
// Diagnostics sanitization (privacy canary)
// ---------------------------------------------------------------------------------------------

#[test]
fn doctor_report_redacts_home_paths_and_never_echoes_session_text() {
    use std::path::Path;

    let now = 1_750_000_000.0;
    let mut row = make_session("claude-code:default:canary", "Claude Code", now - 5.0);
    row.title = Some("CANARY_TITLE_TEXT_7731".to_string());
    row.task_label = Some("CANARY_TASK_LABEL_7731".to_string());
    row.cwd = Some("/home/canary-user/Projects/secret-proj".to_string());

    let snap = CollectionSnapshot {
        collected_at: now,
        sessions: vec![row],
        warnings: vec![
            "Claude Code: unreadable file /home/canary-user/.claude/projects/secret-proj/a.jsonl"
                .to_string(),
            "Cursor: skipped C:\\Users\\canary-user\\AppData\\Roaming\\Cursor\\state.vscdb"
                .to_string(),
            "Other: /home/canary-user2/keep-this-sibling".to_string(),
        ],
        timings_ms: BTreeMap::new(),
        adapters: vec![AdapterDiscovery {
            id: "claude-code".into(),
            display_name: "Claude Code".into(),
            accent_color: "#d97757".into(),
            detected: true,
            session_count: 1,
            duration_ms: 1.0,
            detail: Some("/home/canary-user/.claude".into()),
            locations: vec![],
            stores: vec![],
        }],
        total_duration_ms: 2.0,
        fingerprint: 7,
        discovery_revision: 0,
    };
    let notes = vec!["Catalog at /home/canary-user/.local/share/convoylens".to_string()];

    let report = doctor_report_with_home(&snap, &notes, Some(Path::new("/home/canary-user")));
    assert!(!report.contains("/home/canary-user/"), "{report}");
    assert!(report.contains("~/.claude/projects/secret-proj/a.jsonl"));
    assert!(report.contains("~/.local/share/convoylens"));
    // Sibling user directory with the same prefix is NOT mangled
    assert!(report.contains("/home/canary-user2/keep-this-sibling"));
    // Session text never reaches the diagnostics report
    assert!(!report.contains("CANARY_TITLE_TEXT_7731"));
    assert!(!report.contains("CANARY_TASK_LABEL_7731"));

    // Windows backslash variant
    let win = sanitize_diagnostic_text(
        "skipped C:\\Users\\canary-user\\AppData\\x.db",
        Some(Path::new("C:\\Users\\canary-user")),
    );
    assert_eq!(win, "skipped ~\\AppData\\x.db");
    let mixed = sanitize_diagnostic_text(
        "at C:/Users/canary-user/repo",
        Some(Path::new("C:\\Users\\canary-user")),
    );
    assert_eq!(mixed, "at ~/repo");
    // Root-like homes are never used for redaction
    assert_eq!(
        sanitize_diagnostic_text("/etc/x", Some(Path::new("/"))),
        "/etc/x"
    );
    assert_eq!(sanitize_diagnostic_text("/etc/x", None), "/etc/x");

    // The env-backed wrapper still renders the table
    assert!(doctor_report(&snap, &[]).contains("Claude Code"));
}

// ---------------------------------------------------------------------------------------------
// Settings file round trip
// ---------------------------------------------------------------------------------------------

#[test]
fn settings_keep_every_field_and_unknown_keys() {
    let dir = tempdir().unwrap();
    // Synthetic settings file with every known field and one unknown key.
    let path = dir.path().join("settings.json");
    std::fs::write(
        &path,
        r#"{
  "view": {"period": "7d", "group_by": "source", "search": "refactor", "source": "Claude Code", "project": "demo-workspace", "model": null, "channel": null},
  "show_task_labels": false,
  "timeline": true,
  "timeline_window": 86400,
  "notify": true,
  "sort": ["tokens", false],
  "columns": {"model": 140, "tokens": 90},
  "layout": {"v": 2, "sidebar": false, "inspector": true, "inspector_width": 420, "timeline_height": 240},
  "ui_scale": 1.25,
  "compact": true,
  "model_aliases": {"local-model": "openai/gpt-5"},
  "unknown_key": "kept"
}"#,
    )
    .unwrap();

    let loaded = load_settings(Some(&path));
    assert_eq!(loaded.view.period, Period::Days7d);
    assert_eq!(loaded.view.group_by, GroupBy::Source);
    assert_eq!(loaded.view.search, "refactor");
    assert_eq!(loaded.view.source, "Claude Code");
    assert_eq!(loaded.view.project.as_deref(), Some("demo-workspace"));
    assert!(!loaded.show_task_labels);
    assert!(loaded.notify);
    assert_eq!(loaded.timeline_window, 86_400);
    assert_eq!(loaded.sort, ("tokens".to_string(), false));
    assert_eq!(loaded.columns.get("model"), Some(&140));
    assert!(!loaded.layout.sidebar);
    assert_eq!(loaded.layout.inspector_width, 420);
    assert_eq!(loaded.ui_scale, 1.25);
    assert!(loaded.compact);
    assert_eq!(
        loaded.model_aliases.get("local-model").map(String::as_str),
        Some("openai/gpt-5")
    );
    assert_eq!(
        loaded.extra.get("unknown_key"),
        Some(&serde_json::json!("kept"))
    );

    // Round-trip into a fresh nested data dir preserves everything (incl. unknown keys)
    let nested = dir
        .path()
        .join("Data")
        .join("convoylens")
        .join("settings.json");
    save_settings(&loaded, Some(&nested)).unwrap();
    let again = load_settings(Some(&nested));
    assert_eq!(again, loaded);
}

#[test]
fn settings_unreadable_or_corrupt_files_hide_task_labels() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("settings.json");

    // Missing file = first start: regular defaults, task labels visible.
    let first_start = load_settings(Some(&path));
    assert_eq!(first_start, AppSettings::default());
    assert!(first_start.show_task_labels);

    // Synthetic corrupt contents: not JSON, wrong top-level type, empty, invalid UTF-8.
    let corrupt: [&[u8]; 4] = [
        b"{\"show_task_labels\": fal",
        b"[1, 2, 3]",
        b"",
        b"\xff\xfe{}",
    ];
    for bytes in corrupt {
        std::fs::write(&path, bytes).unwrap();
        let loaded = load_settings(Some(&path));
        assert!(
            !loaded.show_task_labels,
            "corrupt {bytes:?} must hide labels"
        );
        assert_eq!(
            AppSettings {
                show_task_labels: true,
                ..loaded
            },
            AppSettings::default(),
            "everything else falls back to the defaults"
        );
    }

    // Unreadable: a directory where the settings file is expected.
    let as_dir = dir.path().join("dir-settings.json");
    std::fs::create_dir(&as_dir).unwrap();
    assert!(!load_settings(Some(&as_dir)).show_task_labels);

    // Present but unusable value: hidden, readable fields are kept.
    std::fs::write(&path, r#"{"show_task_labels":"yes","compact":true}"#).unwrap();
    let bad_value = load_settings(Some(&path));
    assert!(!bad_value.show_task_labels);
    assert!(bad_value.compact);

    // Valid file without the key (older shape) keeps the documented default.
    std::fs::write(&path, r#"{"view":{"period":"future_30d"},"compact":true}"#).unwrap();
    let without_key = load_settings(Some(&path));
    assert!(without_key.show_task_labels);
    assert!(without_key.compact);

    // An explicit value survives per-field fallback.
    std::fs::write(
        &path,
        r#"{"view":{"period":"future_30d"},"show_task_labels":true}"#,
    )
    .unwrap();
    assert!(load_settings(Some(&path)).show_task_labels);
}

#[cfg(unix)]
#[test]
fn settings_refuse_symlinked_file_and_directory() {
    use std::os::unix::fs::symlink;

    let dir = tempdir().unwrap();
    let victim = dir.path().join("victim.json");
    std::fs::write(&victim, b"SYNTHETIC").unwrap();
    let link = dir.path().join("settings.json");
    symlink(&victim, &link).unwrap();
    assert!(save_settings(&AppSettings::default(), Some(&link)).is_err());
    assert_eq!(std::fs::read(&victim).unwrap(), b"SYNTHETIC");

    let real = dir.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    let link_dir = dir.path().join("convoylens");
    symlink(&real, &link_dir).unwrap();
    assert!(
        save_settings(
            &AppSettings::default(),
            Some(&link_dir.join("settings.json"))
        )
        .is_err()
    );
    assert_eq!(std::fs::read_dir(&real).unwrap().count(), 0);
}

#[test]
fn fingerprint_tracks_reasoning_effort_changes() {
    let mut s = make_session("hermes:default:s1", "Hermes", 1_750_000_000.0);
    let fp_none = fingerprint(std::slice::from_ref(&s));

    s.reasoning_effort = Some("high".to_string());
    let fp_high = fingerprint(std::slice::from_ref(&s));
    assert_ne!(fp_none, fp_high);

    s.reasoning_effort = Some("xhigh".to_string());
    let fp_xhigh = fingerprint(std::slice::from_ref(&s));
    assert_ne!(fp_high, fp_xhigh);
    assert_ne!(fp_none, fp_xhigh);
}

#[test]
fn period_1h_and_custom_hours_filtering_facets_and_settings() {
    let now = 1_750_000_000.0;
    let mut running = make_session("hermes:default:run", "Hermes", now - 10_000.0);
    running.status = Status::Active;
    running.live = Some(true);

    let s_30m = make_session("hermes:default:30m", "Hermes", now - 1_800.0);
    let s_3h = make_session("hermes:default:3h", "Hermes", now - 3.0 * 3_600.0);
    let s_10h = make_session("hermes:default:10h", "Hermes", now - 10.0 * 3_600.0);
    let s_3d = make_session("hermes:default:3d", "Hermes", now - 3.0 * 86_400.0);
    let rows = vec![running, s_30m, s_3h, s_10h, s_3d];

    // 1h includes running + 30m
    let st_1h = ViewState {
        period: Period::Hour1h,
        ..ViewState::default()
    };
    let res_1h = filter_rows(&rows, &st_1h, now);
    assert_eq!(res_1h.len(), 2);

    // Custom 6h includes running + 30m + 3h (excludes 10h and 3d)
    let st_6h = ViewState {
        period: Period::Custom,
        custom_hours: Some(6),
        ..ViewState::default()
    };
    let res_6h = filter_rows(&rows, &st_6h, now);
    assert_eq!(res_6h.len(), 3);

    // Facets expose all 6 period keys including 1h and custom (using active custom_hours=6)
    let facets = facet_counts(&rows, &st_6h, now);
    assert_eq!(facets.period.get("live"), Some(&1));
    assert_eq!(facets.period.get("1h"), Some(&2));
    assert_eq!(facets.period.get("custom"), Some(&3));
    assert_eq!(facets.period.get("24h"), Some(&4));
    assert_eq!(facets.period.get("7d"), Some(&5));
    assert_eq!(facets.period.get("all"), Some(&5));

    // Default custom hours and clamping
    assert_eq!(
        Period::Custom.window_seconds_with_custom(None),
        Some(f64::from(DEFAULT_CUSTOM_PERIOD_HOURS) * 3_600.0)
    );
    assert_eq!(clamp_custom_hours(0), 1);
    assert_eq!(clamp_custom_hours(99_999), MAX_CUSTOM_PERIOD_HOURS);

    // Outside-period search hits respect 1h and custom periods
    let st_search_1h = ViewState {
        period: Period::Hour1h,
        search: "hermes".to_string(),
        ..ViewState::default()
    };
    assert_eq!(outside_period_hits(&rows, &st_search_1h, now), 3);

    // Settings round-trip clamps out-of-range custom_hours and stays compatible with legacy JSON
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("settings.json");
    let mut cfg = AppSettings::default();
    cfg.view.period = Period::Custom;
    cfg.view.custom_hours = Some(0);
    save_settings(&cfg, Some(&cfg_path)).unwrap();
    let loaded = load_settings(Some(&cfg_path));
    assert_eq!(loaded.view.period, Period::Custom);
    assert_eq!(loaded.view.custom_hours, Some(1));

    // Legacy settings without `custom_hours` deserialize cleanly
    std::fs::write(&cfg_path, r#"{"view":{"period":"1h"}}"#).unwrap();
    let legacy = load_settings(Some(&cfg_path));
    assert_eq!(legacy.view.period, Period::Hour1h);
    assert_eq!(legacy.view.custom_hours, None);
}

// ---------------------------------------------------------------------------------------------
// Shared comparison key (synthetic paths in a temp dir)
// ---------------------------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn compare_forms_resolve_symlink_aliases_and_missing_tails() {
    use convoylens_core::paths::{compare_forms, conflicts_with_monitored_roots, is_within_any};
    let tmp = tempdir().unwrap();
    let real = tmp.path().join("real-agent");
    std::fs::create_dir_all(real.join("sessions")).unwrap();
    let alias = tmp.path().join("alias-agent");
    std::os::unix::fs::symlink(&real, &alias).unwrap();

    // Alias and real path share the resolved form, also for a missing tail.
    let a = compare_forms(&alias.join("sessions").join("not-yet")).unwrap();
    let r = compare_forms(&real.join("sessions").join("not-yet")).unwrap();
    assert_eq!(a.resolved, r.resolved);
    assert_ne!(a.lexical, r.lexical);

    // `.` is dropped; `..` behind a symlink follows the file system, not the lexical path.
    let dot = compare_forms(&real.join(".").join("sessions")).unwrap();
    assert_eq!(dot.lexical, real.join("sessions"));
    let up = compare_forms(&alias.join("sessions").join("..").join("x")).unwrap();
    assert_eq!(up.resolved, std::fs::canonicalize(&real).unwrap().join("x"));

    // A root reached through an alias is protected, for children and ancestors.
    let roots = vec![alias.clone()];
    assert!(conflicts_with_monitored_roots(&real.join("data"), &roots));
    assert!(conflicts_with_monitored_roots(tmp.path(), &roots));
    assert!(!conflicts_with_monitored_roots(
        &tmp.path().join("other"),
        &roots
    ));

    // Export containment: inside counts, ancestors do not.
    assert_eq!(is_within_any(&real.join("x.csv"), &roots), Some(true));
    assert_eq!(
        is_within_any(&tmp.path().join("x.csv"), &roots),
        Some(false)
    );
}

#[test]
fn monitored_roots_cover_editor_variants_servers_flatpak_cline_and_windows_hermes() {
    use convoylens_core::paths::monitored_agent_roots;
    let home = std::path::Path::new("/synthetic/home");
    let roots = monitored_agent_roots(home);
    for rel in [
        ".cline",
        ".config/Code - Insiders",
        ".config/VSCodium - Insiders",
        "Library/Application Support/Code - OSS",
        "AppData/Roaming/Windsurf",
        "AppData/Local/hermes",
        ".vscode-server",
        ".vscodium-server",
        ".var/app/com.visualstudio.code",
    ] {
        assert!(roots.contains(&home.join(rel)), "missing {rel}");
    }
}

#[cfg(windows)]
#[test]
fn compare_forms_fold_case_and_drop_verbatim_prefix_on_windows() {
    use convoylens_core::paths::compare_forms;
    let tmp = tempdir().unwrap();
    let upper = tmp.path().join("Agent").join("Sessions");
    std::fs::create_dir_all(&upper).unwrap();
    let a = compare_forms(&upper).unwrap();
    let lower = std::path::PathBuf::from(upper.to_string_lossy().to_lowercase());
    let b = compare_forms(&lower).unwrap();
    assert_eq!(a.lexical, b.lexical);
    assert_eq!(a.resolved, b.resolved);
    assert!(!a.resolved.to_string_lossy().starts_with(r"\\?\"));
    let verbatim = std::path::PathBuf::from(format!(r"\\?\{}", upper.display()));
    assert_eq!(compare_forms(&verbatim).unwrap().resolved, a.resolved);
}

/// Windows device/UNC write targets are refused before any file system
/// access (they are only compared lexically and could alias a monitored root). No network path
/// is touched: the UNC host below is never contacted because the check is purely lexical.
#[cfg(windows)]
#[test]
fn device_and_unc_write_targets_are_refused_on_windows() {
    use convoylens_core::export::validate_export_target;
    use convoylens_core::paths::{DataDirResolution, resolve_data_dir_with};
    let tmp = tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    let device_store = format!(r"\\.\{}", home.join(".codex").join("lens").display());
    let resolution = resolve_data_dir_with(
        Some(std::ffi::OsStr::new(&device_store)),
        Some(&home),
        None,
        None,
    );
    assert!(
        matches!(resolution, DataDirResolution::InvalidOverride(_)),
        "device alias of a monitored root must be refused"
    );
    assert!(!home.join(".codex").join("lens").exists());

    let device_export = std::path::PathBuf::from(format!(
        r"\\.\{}",
        home.join(".codex").join("x.json").display()
    ));
    assert!(validate_export_target(&device_export, &[]).is_err());
    let unc_export = std::path::PathBuf::from(r"\\convoylens-synthetic-host\share\x.json");
    assert!(validate_export_target(&unc_export, &[]).is_err());
}

/// An isolated home is made absolute before validation and use (the absolute
/// form is validated again; a relative value under a UNC working directory would be refused).
#[test]
fn custom_home_is_made_absolute_before_use() {
    use convoylens_core::paths::absolutize_custom_home;
    let abs = absolutize_custom_home(std::path::Path::new("relative-synthetic-home")).unwrap();
    assert!(abs.is_absolute());
    assert!(abs.ends_with("relative-synthetic-home"));
}

/// Pure local-path rule on Windows (no file system access).
#[cfg(windows)]
#[test]
fn local_path_rule_requires_a_drive_on_windows() {
    use convoylens_core::paths::{absolutize_custom_home, ensure_local_path};
    use std::path::Path;
    for ok in [r"C:\synthetic", r"\\?\C:\synthetic"] {
        assert!(ensure_local_path(Path::new(ok), "x").is_ok(), "{ok}");
    }
    for bad in [
        r"\synthetic",
        r"synthetic",
        r"\\convoylens-synthetic-host\share\x",
        r"\\.\C:\synthetic",
        r"\\?\UNC\convoylens-synthetic-host\share",
    ] {
        assert!(ensure_local_path(Path::new(bad), "x").is_err(), "{bad}");
    }
    // A drive-less rooted home takes the current drive here (local test cwd) and is accepted;
    // the absolute form is what gets validated.
    let abs = absolutize_custom_home(Path::new(r"\synthetic-home")).unwrap();
    assert!(ensure_local_path(&abs, "x").is_ok());
}

/// The reverse alias direction. An isolated home with a device prefix would
/// make every monitored root a device path (compared lexically only), so a plain drive path
/// into an agent store could pass. Such a home is refused outright (pure check).
#[cfg(windows)]
#[test]
fn device_alias_homes_are_refused_on_windows() {
    use convoylens_core::paths::{DataDirResolution, resolve_data_dir_with, validate_custom_home};
    let tmp = tempdir().unwrap();
    let home = tmp.path().join("home");
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    let device_home = std::path::PathBuf::from(format!(r"\\.\{}", home.display()));
    assert!(validate_custom_home(&device_home).is_err());
    assert!(validate_custom_home(&home).is_ok());
    let store_dir = home.join(".codex").join("lens");
    for env_data_dir in [None, Some(store_dir.as_os_str())] {
        let resolution = resolve_data_dir_with(env_data_dir, Some(&device_home), None, None);
        assert!(
            matches!(resolution, DataDirResolution::InvalidOverride(_)),
            "device-alias home must be refused"
        );
    }
    assert!(!store_dir.exists());
}
