import { render, screen, fireEvent } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { Inspector } from "../components/Inspector";
import {
  countedRows,
  coveredWrapperIds,
  crossProjectWraps,
  projectTotals,
} from "../lib/accounting";
import {
  breakdownOf,
  buildSyntheticPreviewPayload,
  costOf,
  estimateTotalOf,
  groupNode,
  sessionNode,
  usageSeriesOf,
} from "../lib/syntheticPreview";
import type { ProjectSummary, Session, TreeNode, ViewPayload, ViewState } from "../lib/types";
import { computeDeduplicatedLeaderboard } from "../views/AnalyticsView";
import { ProjectsView } from "../views/ProjectsView";

// A wrapper session (T3 Code thread) whose wrapped
// native session is in the same set adds its own tokens/costs to no multi-session sum.
// All rows below are SYNTHETIC.

const NOW = 1_796_918_400;
const NATIVE = "synthetic:codex:native-1";
const WRAPPER = "synthetic:t3:wrap-1";

function baseRow(): Session {
  const stack = [...buildSyntheticPreviewPayload().tree];
  while (stack.length) {
    const n = stack.pop()!;
    if (n.row) return n.row;
    stack.push(...n.children);
  }
  throw new Error("synthetic preview has no rows");
}

function row(id: string, source: string, overrides: Partial<Session> = {}): Session {
  return {
    ...baseRow(),
    id,
    source,
    parent_id: null,
    root_id: id,
    relation: null,
    status: "idle",
    live: false,
    channel: "cli",
    project: "proj-a",
    model: "gpt-5.4",
    input_tokens: 100,
    output_tokens: 20,
    cache_read_tokens: 0,
    cache_write_tokens: 0,
    cost_usd: 0.5,
    cost_scope: "own",
    started_at: NOW - 900,
    updated_at: NOW - 600,
    ended_at: NOW - 600,
    usage_buckets: [[NOW - 600, 120]],
    links: null,
    ...overrides,
  };
}

const native = (overrides: Partial<Session> = {}) => row(NATIVE, "Codex", overrides);
const wrapper = (target = NATIVE, overrides: Partial<Session> = {}) =>
  row(WRAPPER, "T3 Code", { links: [{ kind: "wraps", id: target }], ...overrides });

function node(r: Session, overrides: Partial<TreeNode> = {}): TreeNode {
  return { ...sessionNode(r), ...overrides };
}

const VIEW: ViewState = {
  period: "all",
  source: "all",
  project: null,
  channel: null,
  model: null,
  search: "",
  group_by: "source",
};

describe("wrapper-covered-once rule: shared helper", () => {
  it("covers a wrapper whose measured target is in the set, in any order", () => {
    expect([...coveredWrapperIds([native(), wrapper()])]).toEqual([WRAPPER]);
    expect([...coveredWrapperIds([wrapper(), native()])]).toEqual([WRAPPER]);
    expect(countedRows([native(), wrapper()]).map((r) => r.id)).toEqual([NATIVE]);
  });

  it("keeps the wrapper when the target is absent, unmeasured, a wrapper, or the link is foreign", () => {
    expect(coveredWrapperIds([wrapper()]).size).toBe(0);
    expect(coveredWrapperIds([native(), wrapper("synthetic:codex:other")]).size).toBe(0);
    expect(
      coveredWrapperIds([native({ input_tokens: null, output_tokens: null }), wrapper()]).size,
    ).toBe(0);
    expect(
      coveredWrapperIds([native(), wrapper(NATIVE, { links: [{ kind: "wrapped_by", id: NATIVE }] })])
        .size,
    ).toBe(0);
    expect(coveredWrapperIds([wrapper(WRAPPER)]).size).toBe(0);
    const a = row("synthetic:t3:a", "T3 Code", { links: [{ kind: "wraps", id: "synthetic:t3:b" }] });
    const b = row("synthetic:t3:b", "T3 Code", { links: [{ kind: "wraps", id: "synthetic:t3:a" }] });
    expect(coveredWrapperIds([a, b]).size).toBe(0);
  });

  it("projectTotals drops a cross-project wrapper only when its target project is in scope", () => {
    const a = projectSummary("proj-a", []);
    const c = projectSummary("proj-c", [{ target_projects: ["proj-a"], tokens: 120 }]);
    expect(projectTotals([a, c])).toEqual({
      sessions: 2,
      tokens: 120,
      measurable: 1,
      totalCount: 1,
      activeProjects: 0,
    });
    expect(projectTotals([c])).toMatchObject({ tokens: 120, measurable: 1, totalCount: 1 });
    const unmeasured = projectSummary("proj-d", [{ target_projects: ["proj-a"], tokens: null }]);
    unmeasured.breakdown = { ...unmeasured.breakdown, total: 0, measurable: 0, count: 1 };
    expect(projectTotals([a, unmeasured])).toMatchObject({ tokens: 120, measurable: 1, totalCount: 1 });
  });

  it("crossProjectWraps lists only wrappers whose target lives in another project", () => {
    const all = [native(), wrapper(NATIVE, { project: "proj-c" })];
    expect(crossProjectWraps("proj-c", [all[1]], all)).toEqual([
      { target_projects: ["proj-a"], tokens: 120 },
    ]);
    expect(crossProjectWraps("proj-a", [all[0]], all)).toEqual([]);
    const same = [native(), wrapper()];
    expect(crossProjectWraps("proj-a", same, same)).toEqual([]);
  });
});

function projectSummary(
  name: string,
  cross: ProjectSummary["cross_project_wraps"],
): ProjectSummary {
  return {
    name,
    display_path: `/synthetic/${name}`,
    sessions: 1,
    subagents: 0,
    running: 0,
    open: 0,
    sources: ["Codex"],
    models: ["gpt-5.4"],
    breakdown: {
      fresh_input: 100,
      unclassified_input: 0,
      cache_read: 0,
      cache_write: 0,
      output: 20,
      total: 120,
      cache_share: 0,
      cache_fraction: 0,
      measurable: 1,
      cache_measurable: 1,
      count: 1,
    },
    cost_usd: null,
    estimated_cost_usd: null,
    lines_added: null,
    lines_removed: null,
    latest: NOW - 600,
    cross_project_wraps: cross,
  };
}

describe("wrapper-covered-once rule: views", () => {
  it("ProjectsView KPI totals count a cross-project wrapper once", () => {
    const payload: ViewPayload = {
      ...buildSyntheticPreviewPayload(),
      projects: [
        projectSummary("proj-a", []),
        projectSummary("proj-c", [{ target_projects: ["proj-a"], tokens: 120 }]),
      ],
    };
    render(
      <ProjectsView
        payload={payload}
        nowSec={NOW}
        view={VIEW}
        sidebarOpen={true}
        onToggleSidebar={vi.fn()}
        onUpdateView={vi.fn()}
        onResetFilters={vi.fn()}
        onOpenProject={vi.fn()}
      />,
    );
    expect(screen.getByText("1 of 1 measured")).toBeInTheDocument();
    expect(screen.queryByText("2 of 2 measured")).not.toBeInTheDocument();
    expect(screen.queryByText("240")).not.toBeInTheDocument();
    // Only the wrapper's project selected: its own measurement counts.
    fireEvent.change(screen.getByLabelText("Filter projects"), { target: { value: "proj-c" } });
    expect(screen.getByText("1 of 1 measured")).toBeInTheDocument();
  });

  it("Analytics leaderboards add no wrapper tokens or cost to any group", () => {
    const sessions = [native(), wrapper()];
    const bySource = computeDeduplicatedLeaderboard(sessions, (s) => s.source);
    const stat = Object.fromEntries(bySource.items);
    expect(stat["Codex"]).toMatchObject({ tokens: 120, measurable: 1, cost: 0.5, costCount: 1 });
    expect(stat["T3 Code"]).toMatchObject({ tokens: 0, measurable: 0, sessions: 1, covered: 1 });
    expect(stat["T3 Code"].costCount).toBe(0);
    const byProject = computeDeduplicatedLeaderboard(sessions, (s) => s.project);
    expect(byProject.items).toHaveLength(1);
    expect(byProject.items[0][1]).toMatchObject({ tokens: 120, measurable: 1, sessions: 2, cost: 0.5 });
    // Target outside the view: the wrapper counts.
    const alone = computeDeduplicatedLeaderboard([wrapper()], (s) => s.source);
    expect(alone.items[0][1]).toMatchObject({ tokens: 120, measurable: 1, covered: 0 });
  });

  it("Inspector folder aggregate counts wrapper and wrapped session once", () => {
    const group = groupNode("proj-a", [node(native()), node(wrapper())]);
    const folder: TreeNode = { ...group, kind: "project", iid: "project:proj-a", key: "proj-a" };
    const payload: ViewPayload = {
      ...buildSyntheticPreviewPayload(),
      tree: [folder],
      estimates: { [NATIVE]: 0.25, [WRAPPER]: 0.25 },
      burn_rates: {},
    };
    render(
      <Inspector
        node={folder}
        payload={payload}
        nowSec={NOW}
        onClose={vi.fn()}
        onSelectIid={vi.fn()}
        onNotify={vi.fn()}
      />,
    );
    expect(screen.getByText("Aggregated Tokens")).toBeInTheDocument();
    expect(screen.getByText("1/1 measured · 1 wrapper via wrapped session")).toBeInTheDocument();
    expect(screen.getByText("(100%)")).toBeInTheDocument();
    expect(screen.queryByText("(50%)")).not.toBeInTheDocument();
    expect(screen.getByText("$0.500")).toBeInTheDocument();
    expect(screen.queryByText("$1.00")).not.toBeInTheDocument();
  });

  it("Inspector view summary source shares count a wrapper once", () => {
    const payload: ViewPayload = {
      ...buildSyntheticPreviewPayload(),
      tree: [node(native()), node(wrapper())],
      burn_rates: {},
    };
    render(
      <Inspector
        node={null}
        payload={payload}
        nowSec={NOW}
        onClose={vi.fn()}
        onSelectIid={vi.fn()}
        onNotify={vi.fn()}
      />,
    );
    expect(screen.getByText("(100%)")).toBeInTheDocument();
    expect(screen.queryByText("(50%)")).not.toBeInTheDocument();
    expect(
      screen.getByTitle("Wrapper sessions: tokens counted via the wrapped session"),
    ).toBeInTheDocument();
  });
});

describe("wrapper-covered-once rule: synthetic preview mirror", () => {
  const rows = [native(), wrapper()];

  it("breakdown, recorded cost and estimate total count the measurement once", () => {
    expect(breakdownOf(rows)).toMatchObject({ total: 120, measurable: 1, count: 1, output: 20 });
    expect(costOf(rows)).toEqual({ total_usd: 0.5, rows_with_cost: 1, total_rows: 1 });
    expect(estimateTotalOf(rows, { [NATIVE]: 0.25, [WRAPPER]: 0.25 })).toBe(0.25);
    expect(breakdownOf([wrapper()]).total).toBe(120);
  });

  it("hourly, daily and heatmap series count the measurement once", () => {
    const series = usageSeriesOf(rows, NOW);
    expect(series.hourly.reduce((a, b) => a + b, 0)).toBe(120);
    expect(series.heatTotal).toBe(120);
    const daily = [...series.dailyMap.values()].flatMap((d) => Object.values(d));
    expect(daily.reduce((a, b) => a + b, 0)).toBe(120);
  });

  it("tree group and parent sums skip a covered wrapper, children still count", () => {
    const child = row("synthetic:t3:wrap-1-child", "T3 Code", {
      parent_id: WRAPPER,
      relation: "subagent",
      input_tokens: 30,
      output_tokens: 10,
    });
    const wrapNode = sessionNode(wrapper(), [sessionNode(child)]);
    expect(wrapNode.stats.own_tokens).toBe(120);
    expect(wrapNode.stats.subtree_tokens).toBe(160);
    const group = groupNode("proj-a", [sessionNode(native()), wrapNode]);
    expect(group.stats.subtree_tokens).toBe(160);
    expect(group.stats.own_tokens).toBe(160);
    expect(group.stats.measurable).toBe(2);
    expect(group.stats.sessions).toBe(3);
    expect(groupNode("t3", [sessionNode(wrapper())]).stats.subtree_tokens).toBe(120);
  });
});
