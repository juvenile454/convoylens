//! Tree sums count a wrapper once.
//!
//! A T3 Code thread with a resolved `wraps` link mirrors the token usage of the native session
//! it drives. Folder, bundle, chain and subtree sums of the display tree skip the wrapper's own
//! tokens when the wrapped session is in the same subtree; the wrapper node keeps its own
//! numbers. All rows are SYNTHETIC.

use convoylens_core::model::{Relation, Session, SessionLink};
use convoylens_core::tree::{NodeKind, TreeNode, TreeOptions, build_tree, project_iid};
use convoylens_core::view::GroupBy;
use std::collections::HashSet;

const NOW: f64 = 1_796_918_400.0;
const NATIVE: &str = "codex:default:native-1";
const WRAPPER: &str = "t3:default:wrap-1";

fn measured(id: &str, source: &str, input: u64, output: u64) -> Session {
    let mut s = Session::new(id, source, "default", "/synthetic/session");
    s.project = Some("synthetic-project".to_string());
    s.input_tokens = Some(input);
    s.output_tokens = Some(output);
    s.cache_read_tokens = Some(0);
    s.cache_write_tokens = Some(0);
    s.started_at = Some(NOW - 900.0);
    s.updated_at = Some(NOW - 600.0);
    s
}

fn native() -> Session {
    measured(NATIVE, "Codex", 100, 20)
}

fn wrapper(target: &str) -> Session {
    let mut s = measured(WRAPPER, "T3 Code", 100, 20);
    s.links = Some(vec![SessionLink {
        kind: "wraps".to_string(),
        id: target.to_string(),
    }]);
    s
}

fn options(group_by: GroupBy) -> TreeOptions {
    TreeOptions {
        group_by,
        bundle_cron: true,
        pin_running: true,
    }
}

fn find<'a>(nodes: &'a [TreeNode], iid: &str) -> &'a TreeNode {
    let mut stack: Vec<&TreeNode> = nodes.iter().collect();
    while let Some(n) = stack.pop() {
        if n.iid == iid {
            return n;
        }
        stack.extend(n.children.iter());
    }
    panic!("node {iid} not in tree");
}

fn project_folder(tree: &[TreeNode]) -> &TreeNode {
    find(tree, &project_iid("synthetic-project"))
}

#[test]
fn project_folder_counts_wrapper_and_wrapped_session_once() {
    let tree = build_tree(
        &[native(), wrapper(NATIVE)],
        &HashSet::new(),
        options(GroupBy::Project),
    );
    let folder = project_folder(&tree);
    assert_eq!(folder.kind, NodeKind::Project);
    assert_eq!(folder.stats.subtree_tokens, Some(120), "not 240");
    assert_eq!(folder.stats.own_tokens, Some(120));
    assert_eq!(folder.stats.measurable, 1);
    // Both rows stay visible, the wrapper with its own numbers.
    assert_eq!(folder.stats.sessions, 2);
    let wrap = find(&tree, WRAPPER);
    assert_eq!(wrap.stats.own_tokens, Some(120));
    assert_eq!(wrap.stats.subtree_tokens, Some(120));
    assert_eq!(wrap.stats.measurable, 1);
    // Row order does not matter.
    let tree = build_tree(
        &[wrapper(NATIVE), native()],
        &HashSet::new(),
        options(GroupBy::Project),
    );
    assert_eq!(project_folder(&tree).stats.subtree_tokens, Some(120));
    // Flat tree: no folder, nothing summed, both roots keep their numbers.
    let flat = build_tree(
        &[native(), wrapper(NATIVE)],
        &HashSet::new(),
        options(GroupBy::None),
    );
    assert_eq!(flat.len(), 2);
    assert!(flat.iter().all(|n| n.stats.subtree_tokens == Some(120)));
}

#[test]
fn wrapper_counts_when_its_target_is_absent() {
    // Target not collected / filtered out.
    let tree = build_tree(
        &[wrapper(NATIVE)],
        &HashSet::new(),
        options(GroupBy::Project),
    );
    let folder = project_folder(&tree);
    assert_eq!(folder.stats.subtree_tokens, Some(120));
    assert_eq!(folder.stats.measurable, 1);
    // Unresolved target ID next to an unrelated native row: two measurements.
    let tree = build_tree(
        &[native(), wrapper("codex:default:other")],
        &HashSet::new(),
        options(GroupBy::Project),
    );
    assert_eq!(project_folder(&tree).stats.subtree_tokens, Some(240));
}

#[test]
fn wrapper_counts_when_its_target_is_only_ancestor_context() {
    // A context row is shown for orientation only and never counted, so it cannot cover.
    let mut ctx = HashSet::new();
    ctx.insert(NATIVE.to_string());
    let tree = build_tree(
        &[native(), wrapper(NATIVE)],
        &ctx,
        options(GroupBy::Project),
    );
    let folder = project_folder(&tree);
    assert_eq!(folder.stats.subtree_tokens, Some(120));
    assert_eq!(folder.stats.measurable, 1);
    assert_eq!(folder.stats.sessions, 1);
}

#[test]
fn children_of_a_covered_wrapper_still_count() {
    let mut child = measured("t3:default:wrap-1-child", "T3 Code", 30, 10);
    child.parent_id = Some(WRAPPER.to_string());
    child.relation = Some(Relation::Subagent);
    let tree = build_tree(
        &[native(), wrapper(NATIVE), child],
        &HashSet::new(),
        options(GroupBy::Project),
    );
    let folder = project_folder(&tree);
    assert_eq!(
        folder.stats.subtree_tokens,
        Some(160),
        "120 native + 40 child"
    );
    assert_eq!(folder.stats.measurable, 2);
    assert_eq!(folder.stats.sessions, 3);
    // The wrapper's own subtree does not contain its target: own + child.
    let wrap = find(&tree, WRAPPER);
    assert_eq!(wrap.stats.own_tokens, Some(120));
    assert_eq!(wrap.stats.subtree_tokens, Some(160));
}

#[test]
fn source_groups_each_count_their_own_members() {
    // Wrapper and target land in different folders: each folder is its own set.
    let tree = build_tree(
        &[native(), wrapper(NATIVE)],
        &HashSet::new(),
        options(GroupBy::Source),
    );
    assert_eq!(find(&tree, "group:Codex").stats.subtree_tokens, Some(120));
    assert_eq!(find(&tree, "group:T3 Code").stats.subtree_tokens, Some(120));
}

#[test]
fn chain_segment_sum_counts_a_wrapper_segment_once() {
    let mut wrap = wrapper(NATIVE);
    wrap.parent_id = Some(NATIVE.to_string());
    wrap.relation = Some(Relation::Continuation);
    let mut sub = measured("codex:default:sub-1", "Codex", 5, 5);
    sub.parent_id = Some(WRAPPER.to_string());
    sub.relation = Some(Relation::Subagent);
    let tree = build_tree(
        &[native(), wrap, sub],
        &HashSet::new(),
        options(GroupBy::None),
    );
    let chain = find(&tree, &format!("chain:{NATIVE}"));
    assert_eq!(chain.kind, NodeKind::Chain);
    assert_eq!(chain.stats.own_tokens, Some(120), "segments: not 240");
    assert_eq!(
        chain.stats.subtree_tokens,
        Some(130),
        "plus segment subagent"
    );
    assert_eq!(chain.stats.measurable, 2);
    assert_eq!(find(&tree, WRAPPER).stats.own_tokens, Some(120));
}

#[test]
fn cron_bundle_counts_a_wrapper_run_once() {
    let mut rows = vec![native(), measured("codex:default:other", "Codex", 7, 3)];
    let mut wrap = wrapper(NATIVE);
    wrap.source = "Codex".to_string();
    rows.push(wrap);
    for r in &mut rows {
        r.channel = Some("cron".to_string());
    }
    let tree = build_tree(&rows, &HashSet::new(), options(GroupBy::None));
    assert_eq!(tree.len(), 1);
    let bundle = &tree[0];
    assert_eq!(bundle.kind, NodeKind::Bundle);
    assert_eq!(bundle.children.len(), 3);
    assert_eq!(bundle.stats.subtree_tokens, Some(130), "120 + 10, not 250");
    assert_eq!(bundle.stats.own_tokens, Some(130));
    assert_eq!(bundle.stats.measurable, 2);
}

#[test]
fn wrapper_whose_target_lacks_tokens_counts() {
    let mut target = native();
    target.input_tokens = None;
    target.output_tokens = None;
    let tree = build_tree(
        &[target, wrapper(NATIVE)],
        &HashSet::new(),
        options(GroupBy::Project),
    );
    let folder = project_folder(&tree);
    assert_eq!(folder.stats.subtree_tokens, Some(120));
    assert_eq!(folder.stats.measurable, 1);
}
