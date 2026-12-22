//! Iterative display tree builder: parent/child linking, deterministic cycle breaking,
//! continuation chain collapsing, grouping (source/project/none), cron bundling,
//! running pin, bottom-up subtree stats, and deterministic sibling sorting.

use crate::links::WRAPS_LINK;
use crate::model::{Relation, SOURCE_ORDER, Session, Status};
use crate::usage::covering_targets;
use crate::view::GroupBy;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub const RUNNING_KEY: &str = "__running__";
pub const NO_PROJECT_IID: &str = "__none__";
pub const DEFAULT_PROFILE: &str = "default";
pub const UNKNOWN_SOURCE: &str = "Unknown";
pub const CRON_CHANNEL: &str = "cron";
pub const MIN_CRON_BUNDLE: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Group,
    Project,
    Profile,
    Chain,
    Bundle,
    Session,
}

impl NodeKind {
    fn is_folder(self) -> bool {
        matches!(
            self,
            NodeKind::Group | NodeKind::Project | NodeKind::Profile
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct NodeStats {
    pub sessions: usize,
    pub active: usize,
    pub live: usize,
    pub recent: usize,
    pub subagents: usize,
    pub subagents_running: usize,
    /// Session: own_total; Chain: sum of segment own_totals (excluding segment subagents);
    /// Folder/Bundle: subtree_tokens. Multi-session sums skip covered wrappers (see
    /// `compute_stats`: a wrapper whose wrapped sessions are all in the same set counts once).
    pub own_tokens: Option<u64>,
    /// Sum over all measurable sessions in subtree, a wrapper whose wrapped sessions are all in
    /// the same subtree counted once (via the wrapped sessions); `None` if none measurable.
    pub subtree_tokens: Option<u64>,
    /// Measured sessions in `subtree_tokens` (covered wrappers not counted).
    pub measurable: usize,
    pub latest: Option<f64>,
    pub earliest: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TreeNode {
    pub iid: String,
    pub kind: NodeKind,
    pub key: String,
    /// For `Session`: its own row. For `Chain`: its latest segment's row.
    pub row: Option<Session>,
    pub children: Vec<TreeNode>,
    pub stats: NodeStats,
    /// Visible only as ancestor context for a filtered descendant; excluded from stats.
    pub context: bool,
    /// Declared `parent_id` is absent from the visible set.
    pub orphan: bool,
    /// `(index_1_based, total_segments)` for segments inside a `Chain`.
    pub segment: Option<(usize, usize)>,
    /// Display title override (used by `Chain` from latest non-empty segment title).
    pub title: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct TreeOptions {
    pub group_by: GroupBy,
    pub bundle_cron: bool,
    pub pin_running: bool,
}

impl Default for TreeOptions {
    fn default() -> Self {
        Self {
            group_by: GroupBy::Source,
            bundle_cron: true,
            pin_running: true,
        }
    }
}

/// Injective project IID: `project:__none__` only for empty project; names starting with `__` get an extra `_`.
pub fn project_iid(name: &str) -> String {
    if name.is_empty() {
        format!("project:{NO_PROJECT_IID}")
    } else if name.starts_with("__") {
        format!("project:_{name}")
    } else {
        format!("project:{name}")
    }
}

struct ArenaNode {
    iid: String,
    kind: NodeKind,
    key: String,
    row: Option<Session>,
    children: Vec<usize>,
    stats: NodeStats,
    context: bool,
    orphan: bool,
    segment: Option<(usize, usize)>,
    title: Option<String>,
}

impl ArenaNode {
    fn new(iid: String, kind: NodeKind, key: String) -> Self {
        Self {
            iid,
            kind,
            key,
            row: None,
            children: Vec::new(),
            stats: NodeStats::default(),
            context: false,
            orphan: false,
            segment: None,
            title: None,
        }
    }
}

/// Build the full iterative display forest from normalized sessions.
pub fn build_tree(
    rows: &[Session],
    context_ids: &HashSet<String>,
    options: TreeOptions,
) -> Vec<TreeNode> {
    let mut arena: Vec<ArenaNode> = Vec::with_capacity(rows.len() + 32);

    // 1. Link & break cycles deterministically
    let roots = link(&mut arena, rows, context_ids);
    // 2. Collapse continuation chains iteratively (preorder)
    let roots = collapse_chains(&mut arena, roots);
    // 3. Group roots into folders (Source/Profile, Project, or flat)
    let mut top = group_roots(&mut arena, roots, options.group_by);
    // 4. Bundle idle childless cron runs per level
    if options.bundle_cron {
        top = bundle_crons(&mut arena, top);
    }
    // 4b. Pin running roots/chains into the top "Running & open" group
    if options.pin_running {
        top = pin_running(&mut arena, top);
    }
    // 5. Compute stats bottom-up over reverse iterative preorder
    let preorder = collect_preorder(&arena, &top);
    compute_stats(&mut arena, &preorder);
    // 6. Sort siblings at every level (chain segments keep link order)
    sort_siblings(&mut arena, &mut top, &preorder);

    materialize(&mut arena, &top)
}

// --- 1. Linking & cycle breaking -----------------------------------------------------------------

fn link(arena: &mut Vec<ArenaNode>, rows: &[Session], context_ids: &HashSet<String>) -> Vec<usize> {
    let mut by_id: HashMap<String, usize> = HashMap::with_capacity(rows.len());
    let mut insertion_order: Vec<(String, usize)> = Vec::with_capacity(rows.len());

    for row in rows {
        if by_id.contains_key(&row.id) {
            continue;
        }
        let idx = arena.len();
        let mut node = ArenaNode::new(row.id.clone(), NodeKind::Session, row.id.clone());
        node.context = context_ids.contains(&row.id);
        node.row = Some(row.clone());
        arena.push(node);
        by_id.insert(row.id.clone(), idx);
        insertion_order.push((row.id.clone(), idx));
    }

    let mut parent_of: HashMap<String, String> = HashMap::new();
    for (rid, idx) in &insertion_order {
        if let Some(ref pid) = arena[*idx].row.as_ref().and_then(|r| r.parent_id.clone())
            && !pid.is_empty()
            && pid != rid
            && by_id.contains_key(pid)
        {
            parent_of.insert(rid.clone(), pid.clone());
        }
    }

    break_cycles(&mut parent_of);

    let mut roots = Vec::new();
    for (rid, idx) in &insertion_order {
        match parent_of.get(rid) {
            None => {
                let declared = arena[*idx]
                    .row
                    .as_ref()
                    .and_then(|r| r.parent_id.as_deref())
                    .filter(|p| !p.is_empty());
                arena[*idx].orphan = declared.is_some_and(|p| !by_id.contains_key(p));
                roots.push(*idx);
            }
            Some(pid) => {
                if let Some(&parent_idx) = by_id.get(pid) {
                    arena[parent_idx].children.push(*idx);
                }
            }
        }
    }
    roots
}

fn break_cycles(parent_of: &mut HashMap<String, String>) {
    let mut done: HashSet<String> = HashSet::new();
    let keys: Vec<String> = parent_of.keys().cloned().collect();
    for start in keys {
        if done.contains(&start) || !parent_of.contains_key(&start) {
            continue;
        }
        let mut path: Vec<String> = Vec::new();
        let mut pos: HashMap<String, usize> = HashMap::new();
        let mut current: Option<String> = Some(start);
        while let Some(cur) = current {
            if done.contains(&cur) {
                break;
            }
            if let Some(&cycle_start) = pos.get(&cur) {
                if let Some(smallest) = path[cycle_start..].iter().min().cloned() {
                    parent_of.remove(&smallest);
                }
                break;
            }
            pos.insert(cur.clone(), path.len());
            path.push(cur.clone());
            current = parent_of.get(&cur).cloned();
        }
        for node_id in path {
            done.insert(node_id);
        }
    }
}

// --- 2. Continuation chains ----------------------------------------------------------------------

fn next_segment(arena: &[ArenaNode], node_idx: usize) -> Option<usize> {
    let mut found = None;
    for &child_idx in &arena[node_idx].children {
        let child = &arena[child_idx];
        if child.kind == NodeKind::Session
            && child
                .row
                .as_ref()
                .is_some_and(|r| r.relation == Some(Relation::Continuation))
        {
            if found.is_some() {
                return None; // Branching stops the linear continuation chain
            }
            found = Some(child_idx);
        }
    }
    found
}

fn collapse_chains(arena: &mut Vec<ArenaNode>, roots: Vec<usize>) -> Vec<usize> {
    let roots = chain_level(arena, roots);
    let mut stack = roots.clone();
    while let Some(idx) = stack.pop() {
        if arena[idx].kind == NodeKind::Session {
            let children = std::mem::take(&mut arena[idx].children);
            arena[idx].children = chain_level(arena, children);
        }
        stack.extend(arena[idx].children.iter().copied());
    }
    roots
}

fn chain_level(arena: &mut Vec<ArenaNode>, nodes: Vec<usize>) -> Vec<usize> {
    let mut out = Vec::with_capacity(nodes.len());
    for node_idx in nodes {
        let Some(mut nxt) = next_segment(arena, node_idx) else {
            out.push(node_idx);
            continue;
        };
        let mut segments = vec![node_idx];
        let mut prev = node_idx;
        loop {
            arena[prev].children.retain(|&c| c != nxt);
            segments.push(nxt);
            prev = nxt;
            match next_segment(arena, nxt) {
                Some(next_idx) => nxt = next_idx,
                None => break,
            }
        }
        out.push(make_chain_node(arena, segments));
    }
    out
}

fn make_chain_node(arena: &mut Vec<ArenaNode>, segments: Vec<usize>) -> usize {
    let count = segments.len();
    for (i, &seg_idx) in segments.iter().enumerate() {
        arena[seg_idx].segment = Some((i + 1, count));
    }
    let head = segments[0];
    let tail = segments[count - 1];
    let head_iid = arena[head].iid.clone();
    let head_orphan = arena[head].orphan;
    let all_context = segments.iter().all(|&idx| arena[idx].context);
    let title = segments.iter().rev().find_map(|&idx| {
        arena[idx]
            .row
            .as_ref()
            .and_then(|r| r.title.as_ref())
            .filter(|t| !t.trim().is_empty())
            .cloned()
    });
    let tail_row = arena[tail].row.clone();

    let chain_idx = arena.len();
    let mut chain = ArenaNode::new(format!("chain:{head_iid}"), NodeKind::Chain, head_iid);
    chain.row = tail_row;
    chain.children = segments;
    chain.context = all_context;
    chain.orphan = head_orphan;
    chain.title = title;
    arena.push(chain);
    chain_idx
}

// --- 3. Grouping ---------------------------------------------------------------------------------

fn bucket_by<F>(arena: &[ArenaNode], nodes: Vec<usize>, key_fn: F) -> Vec<(String, Vec<usize>)>
where
    F: Fn(&ArenaNode) -> String,
{
    let mut index_by_key: HashMap<String, usize> = HashMap::new();
    let mut buckets: Vec<(String, Vec<usize>)> = Vec::new();
    for idx in nodes {
        let key = key_fn(&arena[idx]);
        if let Some(&pos) = index_by_key.get(&key) {
            buckets[pos].1.push(idx);
        } else {
            let pos = buckets.len();
            index_by_key.insert(key.clone(), pos);
            buckets.push((key, vec![idx]));
        }
    }
    buckets
}

fn group_roots(arena: &mut Vec<ArenaNode>, roots: Vec<usize>, group_by: GroupBy) -> Vec<usize> {
    match group_by {
        GroupBy::None => roots,
        GroupBy::Project => {
            let projects = bucket_by(arena, roots, |n| {
                n.row
                    .as_ref()
                    .and_then(|r| r.project.clone())
                    .unwrap_or_default()
            });
            projects
                .into_iter()
                .map(|(name, members)| {
                    let idx = arena.len();
                    let mut folder = ArenaNode::new(project_iid(&name), NodeKind::Project, name);
                    folder.children = members;
                    arena.push(folder);
                    idx
                })
                .collect()
        }
        GroupBy::Source => {
            let sources = bucket_by(arena, roots, |n| {
                n.row
                    .as_ref()
                    .map(|r| r.source.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| UNKNOWN_SOURCE.to_string())
            });
            if sources.len() == 1 {
                return match sources.into_iter().next() {
                    Some((source, members)) => profile_level(arena, &source, members),
                    None => Vec::new(),
                };
            }
            sources
                .into_iter()
                .map(|(source, members)| {
                    let children = profile_level(arena, &source, members);
                    let idx = arena.len();
                    let mut folder =
                        ArenaNode::new(format!("group:{source}"), NodeKind::Group, source);
                    folder.children = children;
                    arena.push(folder);
                    idx
                })
                .collect()
        }
    }
}

fn profile_level(arena: &mut Vec<ArenaNode>, source: &str, members: Vec<usize>) -> Vec<usize> {
    let profiles = bucket_by(arena, members, |n| {
        n.row
            .as_ref()
            .map(|r| r.profile.clone())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| DEFAULT_PROFILE.to_string())
    });
    if profiles.len() < 2 {
        return profiles.into_iter().flat_map(|(_, m)| m).collect();
    }
    profiles
        .into_iter()
        .map(|(profile, bucket)| {
            let idx = arena.len();
            let mut folder = ArenaNode::new(
                format!("profile:{source}:{profile}"),
                NodeKind::Profile,
                profile,
            );
            folder.children = bucket;
            arena.push(folder);
            idx
        })
        .collect()
}

// --- 4. Cron bundling ----------------------------------------------------------------------------

fn bundle_crons(arena: &mut Vec<ArenaNode>, top: Vec<usize>) -> Vec<usize> {
    let top = bundle_level(arena, top, None);
    let mut stack: Vec<usize> = top
        .iter()
        .copied()
        .filter(|&idx| arena[idx].kind.is_folder())
        .collect();
    while let Some(folder_idx) = stack.pop() {
        let suffix = if arena[folder_idx].kind == NodeKind::Project {
            arena[folder_idx]
                .iid
                .strip_prefix("project:")
                .map(str::to_string)
        } else {
            None
        };
        let children = std::mem::take(&mut arena[folder_idx].children);
        arena[folder_idx].children = bundle_level(arena, children, suffix.as_deref());
        for &child_idx in &arena[folder_idx].children {
            if arena[child_idx].kind.is_folder() {
                stack.push(child_idx);
            }
        }
    }
    top
}

fn is_bundleable(node: &ArenaNode) -> bool {
    if node.kind != NodeKind::Session || !node.children.is_empty() || node.context {
        return false;
    }
    let Some(ref row) = node.row else {
        return false;
    };
    row.channel.as_deref() == Some(CRON_CHANNEL) && !row.is_running()
}

fn bundle_level(arena: &mut Vec<ArenaNode>, nodes: Vec<usize>, suffix: Option<&str>) -> Vec<usize> {
    let mut runs_order: Vec<(String, String)> = Vec::new();
    let mut runs: HashMap<(String, String), Vec<usize>> = HashMap::new();

    for &idx in &nodes {
        if is_bundleable(&arena[idx])
            && let Some(row) = arena[idx].row.as_ref()
        {
            let source = if row.source.is_empty() {
                UNKNOWN_SOURCE.to_string()
            } else {
                row.source.clone()
            };
            let profile = if row.profile.is_empty() {
                DEFAULT_PROFILE.to_string()
            } else {
                row.profile.clone()
            };
            let key = (source, profile);
            if !runs.contains_key(&key) {
                runs_order.push(key.clone());
            }
            runs.entry(key).or_default().push(idx);
        }
    }

    let qualifying: Vec<((String, String), Vec<usize>)> = runs_order
        .into_iter()
        .filter_map(|k| {
            let members = runs.remove(&k)?;
            (members.len() >= MIN_CRON_BUNDLE).then_some((k, members))
        })
        .collect();

    if qualifying.is_empty() {
        return nodes;
    }

    let bundled: HashSet<usize> = qualifying
        .iter()
        .flat_map(|(_, members)| members.iter().copied())
        .collect();

    let mut out: Vec<usize> = nodes
        .into_iter()
        .filter(|idx| !bundled.contains(idx))
        .collect();

    for ((source, profile), members) in qualifying {
        let iid = match suffix {
            Some(sfx) => format!("bundle:cron:{source}:{profile}:{sfx}"),
            None => format!("bundle:cron:{source}:{profile}"),
        };
        let bundle_idx = arena.len();
        let mut node = ArenaNode::new(iid, NodeKind::Bundle, "cron".to_string());
        node.children = members;
        arena.push(node);
        out.push(bundle_idx);
    }

    out
}

// --- 4b. Running pin -----------------------------------------------------------------------------

fn subtree_running(arena: &[ArenaNode], root_idx: usize) -> bool {
    let mut stack = vec![root_idx];
    while let Some(idx) = stack.pop() {
        let node = &arena[idx];
        if node.kind == NodeKind::Session
            && !node.context
            && node.row.as_ref().is_some_and(Session::is_running)
        {
            return true;
        }
        stack.extend(node.children.iter().copied());
    }
    false
}

fn extract_running(
    arena: &mut [ArenaNode],
    nodes: Vec<usize>,
    pinned: &mut Vec<usize>,
) -> Vec<usize> {
    let mut kept = Vec::with_capacity(nodes.len());
    for idx in nodes {
        if arena[idx].kind.is_folder() {
            let children = std::mem::take(&mut arena[idx].children);
            arena[idx].children = extract_running(arena, children, pinned);
            if !arena[idx].children.is_empty() {
                kept.push(idx);
            }
        } else if arena[idx].kind != NodeKind::Bundle && subtree_running(arena, idx) {
            pinned.push(idx);
        } else {
            kept.push(idx);
        }
    }
    kept
}

fn pin_running(arena: &mut Vec<ArenaNode>, top: Vec<usize>) -> Vec<usize> {
    let mut pinned = Vec::new();
    let rest = extract_running(arena, top, &mut pinned);
    if pinned.is_empty() {
        return rest;
    }
    let pin_idx = arena.len();
    let mut group = ArenaNode::new(
        format!("group:{RUNNING_KEY}"),
        NodeKind::Group,
        RUNNING_KEY.to_string(),
    );
    group.children = pinned;
    arena.push(group);

    let mut out = Vec::with_capacity(rest.len() + 1);
    out.push(pin_idx);
    out.extend(rest);
    out
}

// --- 5. Bottom-up statistics ---------------------------------------------------------------------

fn collect_preorder(arena: &[ArenaNode], top: &[usize]) -> Vec<usize> {
    let mut order = Vec::with_capacity(arena.len());
    let mut stack: Vec<usize> = top.iter().rev().copied().collect();
    while let Some(idx) = stack.pop() {
        order.push(idx);
        stack.extend(arena[idx].children.iter().rev().copied());
    }
    order
}

fn own_stats(row: &Session) -> NodeStats {
    let tokens = row.own_total();
    let latest = row.updated_at.filter(|t| t.is_finite());
    let earliest = row.started_at.filter(|t| t.is_finite()).or(latest);
    NodeStats {
        sessions: 1,
        active: usize::from(row.status == Status::Active),
        live: usize::from(row.live == Some(true)),
        recent: usize::from(row.status == Status::Recent),
        subagents: 0,
        subagents_running: 0,
        own_tokens: tokens,
        subtree_tokens: tokens,
        measurable: usize::from(tokens.is_some()),
        latest,
        earliest,
    }
}

/// Session nodes counted in stats (non-context, with a row) that take part in the wrapper rule:
/// rows with a `wraps` link and rows another counted row names as `wraps` target. All other
/// rows can neither be covered nor cover, so the rule only has to look at these.
fn wrap_relevant(arena: &[ArenaNode], preorder: &[usize]) -> Vec<bool> {
    let counted = |idx: usize| {
        let node = &arena[idx];
        (node.kind == NodeKind::Session && !node.context)
            .then_some(node.row.as_ref())
            .flatten()
    };
    let mut relevant = vec![false; arena.len()];
    let mut targets: HashSet<&str> = HashSet::new();
    for &idx in preorder {
        let Some(row) = counted(idx) else { continue };
        for link in row.links.iter().flatten() {
            if link.kind == WRAPS_LINK && !link.id.is_empty() && link.id != row.id {
                targets.insert(link.id.as_str());
                relevant[idx] = true;
            }
        }
    }
    if !targets.is_empty() {
        for &idx in preorder {
            if counted(idx).is_some_and(|row| targets.contains(row.id.as_str())) {
                relevant[idx] = true;
            }
        }
    }
    relevant
}

/// Own tokens and measured count of the wrapper rows among `members` that the
/// wrapper-covered-once rule ([`covering_targets`]) drops from a sum over exactly `members`.
fn covered_deduction(arena: &[ArenaNode], members: &[usize]) -> (u64, usize) {
    if members.len() < 2 {
        return (0, 0);
    }
    let covered = covering_targets(members.iter().filter_map(|&i| arena[i].row.as_ref()));
    let mut tokens = 0u64;
    let mut measured = 0usize;
    for &i in members {
        if let Some(row) = arena[i].row.as_ref()
            && covered.contains_key(row.id.as_str())
            && let Some(own) = row.own_total()
        {
            tokens = tokens.saturating_add(own);
            measured += 1;
        }
    }
    (tokens, measured)
}

/// Bottom-up node statistics.
///
/// Wrapper-covered-once rule (same rule as [`crate::usage::covered_wrapper_ids`]): every token sum over several sessions —
/// `subtree_tokens` of folders, bundles, chains and sessions with children, `own_tokens` of
/// folders/bundles (= subtree) and chains (segment sum), and the matching `measurable` —
/// skips the own tokens of a wrapper row (e.g. a T3 Code thread) whose wrapped native sessions
/// are **all** in the same sum's set, i.e. in the same subtree (for a chain's `own_tokens`:
/// among its segments), and measured. The set is always the counted (non-context) sessions of
/// that node's subtree, like the members of a project summary. A wrapper with any target
/// outside the subtree counts there in full (partial coverage never undercounts). The
/// wrapper's own node keeps its own numbers (`own_tokens`, and
/// `subtree_tokens` unless its target sits in its own subtree), and its children always
/// count normally. `sessions`/`active`/`live`/`recent` stay plain row counts.
fn compute_stats(arena: &mut [ArenaNode], preorder: &[usize]) {
    let relevant = wrap_relevant(arena, preorder);
    // Per node: subtree token sum and measured count before the wrapper rule, and the
    // wrapper-relevant counted sessions of its subtree.
    let mut raw: Vec<(Option<u64>, usize)> = vec![(None, 0); arena.len()];
    let mut wrap_members: Vec<Vec<usize>> = vec![Vec::new(); arena.len()];

    for &idx in preorder.iter().rev() {
        let kind = arena[idx].kind;
        let mut stats = if kind == NodeKind::Session && !arena[idx].context {
            arena[idx].row.as_ref().map(own_stats).unwrap_or_default()
        } else {
            NodeStats::default()
        };
        let mut raw_tokens = stats.subtree_tokens;
        let mut raw_measurable = stats.measurable;
        let mut members: Vec<usize> = if relevant[idx] { vec![idx] } else { Vec::new() };

        let count_self = kind != NodeKind::Chain;
        let children: Vec<usize> = arena[idx].children.clone();
        for child_idx in &children {
            let (child_raw_tokens, child_raw_measurable) = raw[*child_idx];
            if let Some(sub_tok) = child_raw_tokens {
                raw_tokens = Some(raw_tokens.unwrap_or(0).saturating_add(sub_tok));
            }
            raw_measurable += child_raw_measurable;
            members.append(&mut wrap_members[*child_idx]);

            let child = &arena[*child_idx];
            let sub = &child.stats;
            stats.sessions += sub.sessions;
            stats.active += sub.active;
            stats.live += sub.live;
            stats.recent += sub.recent;
            stats.subagents += sub.subagents;
            stats.subagents_running += sub.subagents_running;

            if count_self
                && !child.context
                && matches!(child.kind, NodeKind::Session | NodeKind::Chain)
            {
                let head_row = if child.kind == NodeKind::Session {
                    child.row.as_ref()
                } else {
                    child
                        .children
                        .first()
                        .and_then(|&seg| arena[seg].row.as_ref())
                };
                if head_row.is_some_and(|r| r.relation == Some(Relation::Subagent)) {
                    stats.subagents += 1;
                    let running = if child.kind == NodeKind::Session {
                        child.row.as_ref().is_some_and(Session::is_running)
                    } else {
                        child.children.iter().any(|&seg| {
                            !arena[seg].context
                                && arena[seg].row.as_ref().is_some_and(Session::is_running)
                        })
                    };
                    stats.subagents_running += usize::from(running);
                }
            }

            if let Some(lat) = sub.latest.filter(|t| t.is_finite()) {
                stats.latest = Some(match stats.latest {
                    Some(cur) if cur >= lat => cur,
                    _ => lat,
                });
            }
            if let Some(ear) = sub.earliest.filter(|t| t.is_finite()) {
                stats.earliest = Some(match stats.earliest {
                    Some(cur) if cur <= ear => cur,
                    _ => ear,
                });
            }
        }

        // Subtree sum over the counted sessions of this subtree, covered wrappers skipped.
        let (covered_tokens, covered_measurable) = covered_deduction(arena, &members);
        stats.subtree_tokens = raw_tokens.map(|t| t.saturating_sub(covered_tokens));
        stats.measurable = raw_measurable.saturating_sub(covered_measurable);

        if kind == NodeKind::Chain {
            let mut sum: u64 = 0;
            let mut any_known = false;
            for &seg_idx in &children {
                if let Some(tok) = arena[seg_idx].stats.own_tokens {
                    sum = sum.saturating_add(tok);
                    any_known = true;
                }
            }
            // Segment sum over the segments as set: covered wrapper segments skipped.
            let segments: Vec<usize> = children
                .iter()
                .copied()
                .filter(|&seg| relevant[seg])
                .collect();
            let (covered_segment_tokens, _) = covered_deduction(arena, &segments);
            stats.own_tokens = any_known.then_some(sum.saturating_sub(covered_segment_tokens));
        } else if kind != NodeKind::Session {
            stats.own_tokens = stats.subtree_tokens;
        }

        raw[idx] = (raw_tokens, raw_measurable);
        wrap_members[idx] = members;
        arena[idx].stats = stats;
    }
}

// --- 6. Deterministic sibling sorting ------------------------------------------------------------

fn source_rank(source: &str) -> usize {
    SOURCE_ORDER
        .iter()
        .position(|&s| s == source)
        .unwrap_or(SOURCE_ORDER.len())
}

fn running_for_sort(arena: &[ArenaNode], idx: usize) -> bool {
    let stats = &arena[idx].stats;
    stats.active > 0 || stats.live > 0
}

fn cmp_siblings(arena: &[ArenaNode], a_idx: usize, b_idx: usize) -> std::cmp::Ordering {
    let a = &arena[a_idx];
    let b = &arena[b_idx];

    fn rank_tuple(arena: &[ArenaNode], idx: usize) -> (i64, f64, &str) {
        let node = &arena[idx];
        let latest = node.stats.latest.unwrap_or(f64::NEG_INFINITY);
        match node.kind {
            NodeKind::Group => {
                if node.key == RUNNING_KEY {
                    (-1, 0.0, node.key.as_str())
                } else {
                    (source_rank(&node.key) as i64, 0.0, node.key.as_str())
                }
            }
            NodeKind::Project => (i64::from(node.key.is_empty()), -latest, node.key.as_str()),
            _ => (
                i64::from(!running_for_sort(arena, idx)),
                -latest,
                node.iid.as_str(),
            ),
        }
    }

    let (a0, a1, a2) = rank_tuple(arena, a_idx);
    let (b0, b1, b2) = rank_tuple(arena, b_idx);
    a0.cmp(&b0)
        .then_with(|| a1.total_cmp(&b1))
        .then_with(|| a2.cmp(b2))
        .then_with(|| a.iid.cmp(&b.iid))
}

fn cmp_session_children(arena: &[ArenaNode], a_idx: usize, b_idx: usize) -> std::cmp::Ordering {
    fn start_key(node: &ArenaNode) -> (bool, f64, &str) {
        let start = if node.kind == NodeKind::Session {
            node.row
                .as_ref()
                .and_then(|r| r.started_at.or(r.updated_at))
        } else {
            node.stats.earliest
        };
        (start.is_none(), start.unwrap_or(0.0), node.iid.as_str())
    }
    let (a0, a1, a2) = start_key(&arena[a_idx]);
    let (b0, b1, b2) = start_key(&arena[b_idx]);
    a0.cmp(&b0)
        .then_with(|| a1.total_cmp(&b1))
        .then_with(|| a2.cmp(b2))
}

fn sort_siblings(arena: &mut [ArenaNode], top: &mut [usize], preorder: &[usize]) {
    top.sort_by(|&a, &b| cmp_siblings(arena, a, b));
    for &idx in preorder {
        if arena[idx].children.len() > 1 && arena[idx].kind != NodeKind::Chain {
            let kind = arena[idx].kind;
            let mut children = std::mem::take(&mut arena[idx].children);
            if kind == NodeKind::Session {
                children.sort_by(|&a, &b| cmp_session_children(arena, a, b));
            } else {
                children.sort_by(|&a, &b| cmp_siblings(arena, a, b));
            }
            arena[idx].children = children;
        }
    }
}

// --- Materialization (iterative post-order to avoid stack overflow on deep chains/subagents) -----

fn materialize(arena: &mut [ArenaNode], top: &[usize]) -> Vec<TreeNode> {
    let mut built: Vec<Option<TreeNode>> = (0..arena.len()).map(|_| None).collect();
    let mut stack: Vec<(usize, bool)> = top.iter().rev().map(|&idx| (idx, false)).collect();

    while let Some((idx, ready)) = stack.pop() {
        if ready {
            let child_indices = std::mem::take(&mut arena[idx].children);
            let children: Vec<TreeNode> = child_indices
                .into_iter()
                .filter_map(|c| built[c].take())
                .collect();
            let node = &mut arena[idx];
            built[idx] = Some(TreeNode {
                iid: std::mem::take(&mut node.iid),
                kind: node.kind,
                key: std::mem::take(&mut node.key),
                row: node.row.take(),
                children,
                stats: std::mem::take(&mut node.stats),
                context: node.context,
                orphan: node.orphan,
                segment: node.segment,
                title: node.title.take(),
            });
        } else {
            stack.push((idx, true));
            for &child in arena[idx].children.iter().rev() {
                stack.push((child, false));
            }
        }
    }

    top.iter().filter_map(|&idx| built[idx].take()).collect()
}
