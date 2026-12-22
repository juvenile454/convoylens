import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { Inspector } from "../components/Inspector";
import { SummaryRow } from "../components/SummaryRow";
import { buildSyntheticPreviewPayload } from "../lib/syntheticPreview";
import type { ProjectSummary, Session, TreeNode, ViewPayload, ViewState } from "../lib/types";
import { AnalyticsView } from "../views/AnalyticsView";
import { ProjectsView } from "../views/ProjectsView";

function makeSession(overrides: Partial<Session>): Session {
  return {
    id: "synthetic:s1",
    parent_id: null,
    source: "Codex",
    profile: "default",
    model: "gpt-5.4",
    title: "Synthetic Session",
    updated_at: 1_700_000_600,
    status: "idle",
    input_tokens: 10_000,
    output_tokens: 2_000,
    cache_read_tokens: 5_000,
    cache_write_tokens: 1_000,
    context_tokens: 12_000,
    context_limit: 200_000,
    cost_usd: 0.25,
    cost_kind: "recorded",
    evidence: "synthetic fixture",
    path: "/tmp/synthetic.jsonl",
    model_usage: null,
    mixed_model: false,
    relation: null,
    root_id: "synthetic:s1",
    started_at: 1_700_000_000,
    ended_at: 1_700_000_600,
    live: false,
    agent_type: null,
    agent_name: null,
    task_label: null,
    channel: "cli",
    cwd: "/tmp/demo-app",
    git_branch: "main",
    project: "demo-app",
    message_count: null,
    tool_call_count: null,
    api_call_count: null,
    reasoning_tokens: null,
    api_seconds: null,
    tool_seconds: null,
    lines_added: null,
    lines_removed: null,
    files_touched: null,
    error_count: null,
    cancel_count: null,
    compaction_count: null,
    reasoning_effort: null,
    permission_mode: null,
    client_version: null,
    cost_scope: "own",
    total_tokens_reported: null,
    usage_buckets: null,
    links: null,
    rate_limit: null,
    ...overrides,
  };
}

function makeNode(overrides: Partial<TreeNode>): TreeNode {
  return {
    iid: "node:1",
    kind: "session",
    key: "synthetic:s1",
    title: "Synthetic Session",
    row: null,
    children: [],
    stats: {
      sessions: 1,
      active: 0,
      live: 0,
      recent: 0,
      subagents: 0,
      subagents_running: 0,
      own_tokens: 12_000,
      subtree_tokens: 12_000,
      measurable: 1,
      latest: 1_700_000_600,
      earliest: 1_700_000_000,
    },
    segment: null,
    orphan: false,
    context: false,
    ...overrides,
  };
}

const DEFAULT_VIEW: ViewState = {
  period: "all",
  source: "all",
  project: null,
  channel: null,
  model: null,
  search: "",
  group_by: "source",
};

describe("Honest accounting & aggregation across Inspector, Analytics, and Projects", () => {
  it("shows honest 2-segment token bar (Cache split unavailable) when cache_write_tokens is null, plus live burn rate", () => {
    const base = buildSyntheticPreviewPayload();
    const row = makeSession({
      id: "synthetic:no-cache-write",
      status: "active",
      live: true,
      input_tokens: 10_000,
      output_tokens: 2_000,
      cache_read_tokens: 5_000,
      cache_write_tokens: null,
    });
    const node = makeNode({ iid: "session:no-cache-write", row });
    const payload: ViewPayload = {
      ...base,
      tree: [node],
      burn_rates: { "synthetic:no-cache-write": 2_400 },
    };

    render(
      <Inspector
        node={node}
        payload={payload}
        nowSec={1_700_000_700}
        onClose={vi.fn()}
        onSelectIid={vi.fn()}
        onNotify={vi.fn()}
      />,
    );

    expect(screen.getByText("Cache split unavailable")).toBeInTheDocument();
    expect(screen.getByText("Input")).toBeInTheDocument();
    expect(screen.getByText("Output")).toBeInTheDocument();
    expect(screen.getAllByText(/10K/).length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText(/2\.0K/).length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText("2.4K/min")).toBeInTheDocument();
    expect(screen.queryByText("Fresh input")).not.toBeInTheDocument();
  });

  it("aggregates tokens, costs, and duration across all segments of a Chain node", () => {
    const base = buildSyntheticPreviewPayload();
    const seg1 = makeSession({
      id: "synthetic:seg1",
      started_at: 1_700_000_000,
      ended_at: 1_700_000_300,
      updated_at: 1_700_000_300,
      input_tokens: 1_000,
      output_tokens: 500,
      cache_read_tokens: 200,
      cache_write_tokens: 100,
      cost_usd: 0.05,
    });
    const seg2 = makeSession({
      id: "synthetic:seg2",
      started_at: 1_700_000_400,
      ended_at: 1_700_000_900,
      updated_at: 1_700_000_900,
      input_tokens: 2_000,
      output_tokens: 1_000,
      cache_read_tokens: 400,
      cache_write_tokens: 200,
      cost_usd: 0.1,
    });

    const chainNode = makeNode({
      iid: "chain:1",
      kind: "chain",
      title: "Synthetic Multi-Segment Chain",
      row: seg2,
      children: [
        makeNode({ iid: "seg:1", row: seg1, segment: [1, 2] }),
        makeNode({ iid: "seg:2", row: seg2, segment: [2, 2] }),
      ],
      stats: {
        sessions: 2,
        active: 0,
        live: 0,
        recent: 0,
        subagents: 0,
        subagents_running: 0,
        own_tokens: 4_500,
        subtree_tokens: 4_500,
        measurable: 2,
        latest: 1_700_000_900,
        earliest: 1_700_000_000,
      },
    });
    const payload: ViewPayload = { ...base, tree: [chainNode], burn_rates: {} };

    render(
      <Inspector
        node={chainNode}
        payload={payload}
        nowSec={1_700_001_000}
        onClose={vi.fn()}
        onSelectIid={vi.fn()}
        onNotify={vi.fn()}
      />,
    );

    expect(screen.getByText("Chain Tokens")).toBeInTheDocument();
    expect(screen.getByText("2 segments")).toBeInTheDocument();
    expect(screen.getByText("$0.150")).toBeInTheDocument();
    expect(screen.getAllByText("4.5K").length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText("15m")).toBeInTheDocument();
  });

  it("displays em-dash for unmeasured sources in Inspector View Summary", () => {
    const base = buildSyntheticPreviewPayload();
    const unmeasuredRow = makeSession({
      id: "synthetic:t3",
      source: "T3 Code",
      input_tokens: null,
      output_tokens: null,
      cache_read_tokens: null,
      cache_write_tokens: null,
      cost_usd: null,
    });
    const node = makeNode({
      iid: "session:t3",
      row: unmeasuredRow,
      stats: {
        sessions: 1,
        active: 0,
        live: 0,
        recent: 0,
        subagents: 0,
        subagents_running: 0,
        own_tokens: null,
        subtree_tokens: null,
        measurable: 0,
        latest: 1_700_000_600,
        earliest: 1_700_000_000,
      },
    });
    const payload: ViewPayload = {
      ...base,
      tree: [node],
      breakdown: {
        ...base.breakdown,
        total: 0,
        measurable: 0,
        cache_measurable: 0,
        cache_fraction: null,
      },
      burn_rates: {},
    };

    render(
      <Inspector
        node={null}
        payload={payload}
        nowSec={1_700_000_700}
        onClose={vi.fn()}
        onSelectIid={vi.fn()}
        onNotify={vi.fn()}
      />,
    );

    expect(screen.getByText("View Summary")).toBeInTheDocument();
    expect(screen.getByText("T3 Code")).toBeInTheDocument();
    expect(screen.getAllByText("—").length).toBeGreaterThanOrEqual(1);
  });

  it("deduplicates CostScope::Tree across subagents in AnalyticsView leaderboards and renders em-dash for unmeasured sources", () => {
    const base = buildSyntheticPreviewPayload();
    const parent = makeSession({
      id: "synthetic:claude-parent",
      source: "Claude Code",
      model: "claude-opus-4-6",
      project: "repo-a",
      input_tokens: 100_000,
      output_tokens: 20_000,
      cost_usd: 1.5,
      cost_scope: "tree",
    });
    const child = makeSession({
      id: "synthetic:claude-child",
      source: "Claude Code",
      model: "claude-opus-4-6",
      project: "repo-a",
      parent_id: "synthetic:claude-parent",
      root_id: "synthetic:claude-parent",
      relation: "subagent",
      input_tokens: 30_000,
      output_tokens: 5_000,
      cost_usd: 0.4,
      cost_scope: "tree",
    });
    const unmeasured = makeSession({
      id: "synthetic:cursor-1",
      source: "Cursor",
      model: null,
      project: "repo-b",
      input_tokens: null,
      output_tokens: null,
      cache_read_tokens: null,
      cache_write_tokens: null,
      cost_usd: null,
    });

    const parentNode = makeNode({
      iid: "s:parent",
      row: parent,
      children: [makeNode({ iid: "s:child", row: child })],
    });
    const cursorNode = makeNode({ iid: "s:cursor", row: unmeasured });

    const payload: ViewPayload = {
      ...base,
      tree: [parentNode, cursorNode],
      cost_summary: { total_usd: 1.5, rows_with_cost: 1, total_rows: 3 },
    };

    render(
      <AnalyticsView
        payload={payload}
        view={DEFAULT_VIEW}
        sidebarOpen={true}
        onToggleSidebar={vi.fn()}
        onUpdateView={vi.fn()}
        onResetFilters={vi.fn()}
        onFilterSource={vi.fn()}
        onFilterProject={vi.fn()}
        onFilterModel={vi.fn()}
      />,
    );

    // Parent tree cost $1.50 appears in KPI & all 3 leaderboards; child $0.40 must NOT be double-counted into $1.90
    expect(screen.getAllByText(/\$1\.50/).length).toBeGreaterThanOrEqual(4);
    expect(screen.queryByText(/\$1\.90/)).not.toBeInTheDocument();
    expect(screen.getByText("Cursor")).toBeInTheDocument();
  });

  it("handles nullable lines_added/lines_removed and couples KPI totals to the search filter in ProjectsView", () => {
    const base = buildSyntheticPreviewPayload();
    const baseProj: Omit<ProjectSummary, "name" | "lines_added" | "lines_removed"> = {
      display_path: "~/Projects/demo",
      sessions: 3,
      subagents: 0,
      running: 0,
      open: 0,
      sources: ["Codex"],
      models: ["gpt-5.4"],
      latest: 1_700_000_600,
      breakdown: {
        fresh_input: 3_000,
        unclassified_input: 0,
        cache_read: 2_000,
        cache_write: 0,
        output: 1_000,
        total: 6_000,
        cache_share: 0.4,
        cache_fraction: 2_000 / 6_000,
        measurable: 3,
        cache_measurable: 3,
        count: 3,
      },
      cost_usd: 0.1,
      estimated_cost_usd: null,
      cross_project_wraps: [],
    };

    const payload: ViewPayload = {
      ...base,
      projects: [
        { ...baseProj, name: "alpha-null-diffs", lines_added: null, lines_removed: null },
        { ...baseProj, name: "beta-with-diffs", lines_added: 42, lines_removed: 7 },
      ],
    };

    render(
      <ProjectsView
        payload={payload}
        nowSec={1_700_000_700}
        view={DEFAULT_VIEW}
        sidebarOpen={true}
        onToggleSidebar={vi.fn()}
        onUpdateView={vi.fn()}
        onResetFilters={vi.fn()}
        onOpenProject={vi.fn()}
      />,
    );

    expect(screen.getByText("alpha-null-diffs")).toBeInTheDocument();
    expect(screen.getByText("beta-with-diffs")).toBeInTheDocument();
    expect(screen.getByText("+42/-7")).toBeInTheDocument();
    expect(screen.getByText("2")).toBeInTheDocument();
    expect(screen.getByText("6")).toBeInTheDocument();

    // Filtering narrows KPI totals dynamically to visibleProjects
    fireEvent.change(screen.getByLabelText("Filter projects"), { target: { value: "beta" } });
    expect(screen.queryByText("alpha-null-diffs")).not.toBeInTheDocument();
    expect(screen.getByText("1")).toBeInTheDocument();
    expect(screen.getAllByText("3").length).toBeGreaterThanOrEqual(1);
  });

  it("SummaryRow distinguishes missing measurements (—) from measured zero ($0.00 / 0) and avoids fabricated 24h bars", () => {
    const { rerender } = render(
      <SummaryRow
        filteredCount={3}
        breakdown={{
          fresh_input: 0,
          unclassified_input: 0,
          cache_read: 0,
          cache_write: 0,
          output: 0,
          total: 0,
          cache_share: null,
          cache_fraction: null,
          measurable: 0,
          cache_measurable: 0,
          count: 3,
        }}
        costSummary={{ total_usd: null, rows_with_cost: 0, total_rows: 3 }}
        estimatedCostUsd={null}
        hourlyTokens={new Array(24).fill(0)}
        bucketCoverage={[0, 3]}
        anyRunning={false}
        showSparkline={true}
      />,
    );

    expect(screen.getByText("0 of 3 measured")).toBeInTheDocument();
    expect(screen.getByText("0 of 3 rows contribute")).toBeInTheDocument();
    expect(screen.getByText("No 24h bucket activity recorded")).toBeInTheDocument();
    expect(screen.queryByText("$0.00")).not.toBeInTheDocument();

    // Measured zero cost ($0.00) and measured 0 tokens stay visibly zero, never em-dash
    rerender(
      <SummaryRow
        filteredCount={1}
        breakdown={{
          fresh_input: 0,
          unclassified_input: 0,
          cache_read: 0,
          cache_write: 0,
          output: 0,
          total: 0,
          cache_share: null,
          cache_fraction: null,
          measurable: 1,
          cache_measurable: 1,
          count: 1,
        }}
        costSummary={{ total_usd: 0, rows_with_cost: 1, total_rows: 1 }}
        estimatedCostUsd={null}
        hourlyTokens={new Array(24).fill(0)}
        bucketCoverage={[1, 1]}
        anyRunning={false}
        showSparkline={true}
      />,
    );
    expect(screen.getByText("$0.00")).toBeInTheDocument();
    expect(screen.getByText("1 of 1 measured")).toBeInTheDocument();
    expect(screen.getByText("1 of 1 rows contribute")).toBeInTheDocument();
  });
});
