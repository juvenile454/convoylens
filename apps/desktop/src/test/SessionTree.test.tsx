import { fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  SessionTree,
  type TreeJumpRequest,
  countOpenNonActiveSessions,
  formatRunningGroupSummary,
} from "../components/SessionTree";
import { buildSyntheticPreviewPayload } from "../lib/syntheticPreview";
import type { TreeNode, ViewState } from "../lib/types";

const DEFAULT_VIEW: ViewState = {
  period: "all",
  source: "all",
  project: null,
  channel: null,
  model: null,
  search: "",
  group_by: "source",
};

function TreeHarness({
  tree,
  nowSec,
  sourceColors,
  compact = false,
  uiScale = 1.0,
  view = DEFAULT_VIEW,
  jumpRequest = null,
}: {
  tree: TreeNode[];
  nowSec: number;
  sourceColors: Record<string, string>;
  compact?: boolean;
  uiScale?: number;
  view?: ViewState;
  jumpRequest?: TreeJumpRequest | null;
}) {
  const [selectedIid, setSelectedIid] = useState<string | null>(null);
  return (
    <div style={{ height: 600, width: 1000, display: "flex", flexDirection: "column" }}>
      <SessionTree
        tree={tree}
        nowSec={nowSec}
        view={view}
        filteredCount={2}
        filteredSubagents={0}
        outsidePeriodHits={0}
        sourceColors={sourceColors}
        selectedIid={selectedIid}
        onSelect={setSelectedIid}
        jumpRequest={jumpRequest}
        sort={["latest", true]}
        onSortChange={vi.fn()}
        compact={compact}
        uiScale={uiScale}
        mainWidth={1000}
        showTaskLabels={true}
        sidebarOpen={true}
        onToggleSidebar={vi.fn()}
        onUpdateView={vi.fn()}
        onResetFilters={vi.fn()}
      />
      <output data-testid="selected-iid">{selectedIid ?? "none"}</output>
    </div>
  );
}

describe("SessionTree virtualization, compact mode, tooltips & keyboard navigation", () => {
  const origGetBoundingClientRect = Element.prototype.getBoundingClientRect;
  const origClientHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientHeight");
  const origOffsetHeight = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "offsetHeight");

  beforeEach(() => {
    Element.prototype.getBoundingClientRect = function () {
      return {
        x: 0,
        y: 0,
        width: 1000,
        height: 600,
        top: 0,
        left: 0,
        bottom: 600,
        right: 1000,
        toJSON: () => ({}),
      };
    };
    Object.defineProperty(HTMLElement.prototype, "clientHeight", {
      configurable: true,
      value: 600,
    });
    Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
      configurable: true,
      value: 600,
    });
  });

  afterEach(() => {
    Element.prototype.getBoundingClientRect = origGetBoundingClientRect;
    if (origClientHeight) {
      Object.defineProperty(HTMLElement.prototype, "clientHeight", origClientHeight);
    }
    if (origOffsetHeight) {
      Object.defineProperty(HTMLElement.prototype, "offsetHeight", origOffsetHeight);
    }
  });

  it("renders virtualized rows, supports Arrow keyboard navigation & collapse/expand, and shows Own · Subtree tooltip", () => {
    const preview = buildSyntheticPreviewPayload();
    // Give the first child node distinct own vs subtree tokens so the tooltip triggers
    const tree: TreeNode[] = preview.tree.map((grp, idx) =>
      idx === 0 && grp.children[0]
        ? {
            ...grp,
            children: [
              {
                ...grp.children[0],
                stats: {
                  ...grp.children[0].stats,
                  own_tokens: 103_400,
                  subtree_tokens: 150_000,
                },
              },
              ...grp.children.slice(1),
            ],
          }
        : grp,
    );

    render(
      <TreeHarness
        tree={tree}
        nowSec={preview.collected_at}
        sourceColors={preview.source_colors}
      />,
    );

    const grid = screen.getByRole("treegrid", { name: "Sessions" });
    const runningRow = screen.getByText("RUNNING & OPEN").closest('[role="row"]') as HTMLElement;
    // ONLY the top-level __running__ group starts expanded; other source groups remain collapsed
    expect(runningRow).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText("Synthetic: ConvoyLens Core Engine")).toBeInTheDocument();
    const codexGroup = screen.getByText("CODEX").closest('[role="row"]') as HTMLElement;
    expect(codexGroup).toHaveAttribute("aria-expanded", "false");

    // Parent with subagent shows Own · Subtree tooltip on its token cell immediately
    expect(screen.getByTitle(/Own: 103K · Subtree: 150K/)).toBeInTheDocument();

    const firstGroupIid = tree[0].iid;
    const firstChildIid = tree[0].children[0].iid;

    // ArrowDown selects running group, second ArrowDown enters first child
    fireEvent.keyDown(grid, { key: "ArrowDown" });
    expect(screen.getByTestId("selected-iid")).toHaveTextContent(firstGroupIid);

    fireEvent.keyDown(grid, { key: "ArrowDown" });
    expect(screen.getByTestId("selected-iid")).toHaveTextContent(firstChildIid);

    // ArrowLeft on collapsed child jumps back to parent group
    fireEvent.keyDown(grid, { key: "ArrowLeft" });
    expect(screen.getByTestId("selected-iid")).toHaveTextContent(firstGroupIid);

    // ArrowLeft on expanded group collapses it; ArrowRight re-expands it
    fireEvent.keyDown(grid, { key: "ArrowLeft" });
    expect(screen.queryByText("Synthetic: ConvoyLens Core Engine")).not.toBeInTheDocument();

    fireEvent.keyDown(grid, { key: "ArrowRight" });
    expect(screen.getByText("Synthetic: ConvoyLens Core Engine")).toBeInTheDocument();
  });

  it("preserves manual collapse across refresh & search, keeps ended parent status honest, and honors explicit jump past child limit", () => {
    const preview = buildSyntheticPreviewPayload();
    const baseSession = preview.tree[0].children[0].row!;

    // Ended parent with 14 children (1 active child past MAX_CHILDREN_DEFAULT=12)
    const manyChildren: TreeNode[] = Array.from({ length: 14 }, (_, i) => ({
      iid: `child-${i + 1}`,
      kind: "session",
      key: `child-${i + 1}`,
      title: null,
      row: {
        ...baseSession,
        id: `child-${i + 1}`,
        title: `Synthetic: Fanout Child #${i + 1}`,
        relation: "subagent",
        status: i === 13 ? "active" : "ended",
        live: i === 13 ? true : false,
      },
      children: [],
      stats: {
        sessions: 1,
        active: i === 13 ? 1 : 0,
        live: i === 13 ? 1 : 0,
        recent: 0,
        subagents: 0,
        subagents_running: 0,
        own_tokens: 1_000,
        subtree_tokens: 1_000,
        measurable: 1,
        latest: preview.collected_at - 10,
        earliest: preview.collected_at - 100,
      },
      context: false,
      orphan: false,
      segment: null,
    }));

    const endedParentWithActiveChild: TreeNode = {
      iid: "ended-parent",
      kind: "session",
      key: "ended-parent",
      title: null,
      row: {
        ...baseSession,
        id: "ended-parent",
        title: "Synthetic: Ended Parent",
        status: "ended",
        live: false,
      },
      children: manyChildren,
      stats: {
        sessions: 15,
        active: 1,
        live: 1,
        recent: 0,
        subagents: 14,
        subagents_running: 1,
        own_tokens: 5_000,
        subtree_tokens: 19_000,
        measurable: 15,
        latest: preview.collected_at - 10,
        earliest: preview.collected_at - 500,
      },
      context: false,
      orphan: false,
      segment: null,
    };

    const runningGroup: TreeNode = {
      iid: "group:__running__",
      kind: "group",
      key: "__running__",
      title: null,
      row: null,
      children: [endedParentWithActiveChild],
      stats: {
        ...endedParentWithActiveChild.stats,
      },
      context: false,
      orphan: false,
      segment: null,
    };

    const { rerender } = render(
      <TreeHarness
        tree={[runningGroup]}
        nowSec={preview.collected_at}
        sourceColors={preview.source_colors}
      />,
    );

    // Ended parent keeps Ended status glyph and signals active child badge without faking Running status
    const parentRow = screen.getByText("Synthetic: Ended Parent").closest('[role="row"]') as HTMLElement;
    expect(parentRow.querySelector('[aria-label="Ended"]')).not.toBeNull();
    expect(parentRow.querySelector('[aria-label="Running"]')).toBeNull();
    expect(screen.getByLabelText("1 active child")).toHaveTextContent("1 active");

    // Manually collapse __running__
    const collapseBtn = screen.getByText("RUNNING & OPEN").closest('[role="row"]')!.querySelector('button[aria-label="Collapse"]')!;
    fireEvent.click(collapseBtn);
    expect(screen.queryByText("Synthetic: Ended Parent")).not.toBeInTheDocument();

    // Plain refresh (new tree reference) AND search must NOT reopen manually collapsed __running__
    rerender(
      <TreeHarness
        tree={[{ ...runningGroup }]}
        nowSec={preview.collected_at + 5}
        sourceColors={preview.source_colors}
        view={{ ...DEFAULT_VIEW, search: "Ended" }}
      />,
    );
    expect(screen.queryByText("Synthetic: Ended Parent")).not.toBeInTheDocument();

    // Explicit external jump to child-14 (beyond MAX_CHILDREN_DEFAULT=12) expands ancestors AND child limit
    rerender(
      <TreeHarness
        tree={[{ ...runningGroup }]}
        nowSec={preview.collected_at + 5}
        sourceColors={preview.source_colors}
        jumpRequest={{ iid: "child-14", seq: 1 }}
      />,
    );
    expect(screen.getByText("Synthetic: Fanout Child #14")).toBeInTheDocument();
  });

  it("an active context ancestor (not counted itself) still signals its one active child", () => {
    const preview = buildSyntheticPreviewPayload();
    const base = preview.tree[0].children[0].row!;
    const child: TreeNode = {
      iid: "ctx-child",
      kind: "session",
      key: "ctx-child",
      title: null,
      row: { ...base, id: "ctx-child", title: "Synthetic: Matching Child", relation: "subagent", status: "active" },
      children: [],
      stats: { ...preview.tree[0].children[0].stats, sessions: 1, active: 1, live: 1, subagents: 0 },
      context: false,
      orphan: false,
      segment: null,
    };
    // Backend (tree.rs compute_stats) does not count context nodes themselves: active = 1 (the child only).
    const ancestor: TreeNode = {
      iid: "ctx-ancestor",
      kind: "session",
      key: "ctx-ancestor",
      title: null,
      row: { ...base, id: "ctx-ancestor", title: "Synthetic: Context Ancestor", status: "active" },
      children: [child],
      stats: { ...child.stats, sessions: 1, active: 1, live: 1, subagents: 1 },
      context: true,
      orphan: false,
      segment: null,
    };
    const group: TreeNode = {
      iid: "group:hermes",
      kind: "group",
      key: "hermes",
      title: null,
      row: null,
      children: [ancestor],
      stats: { ...ancestor.stats },
      context: false,
      orphan: false,
      segment: null,
    };
    render(
      <TreeHarness
        tree={[group]}
        nowSec={preview.collected_at}
        sourceColors={preview.source_colors}
        jumpRequest={{ iid: "ctx-ancestor", seq: 1 }}
      />,
    );
    const row = screen.getByText("Synthetic: Context Ancestor").closest('[role="row"]') as HTMLElement;
    expect(row).toHaveAttribute("aria-expanded", "false");
    expect(row.querySelector('[aria-label="1 active child"]')).not.toBeNull();
    expect(row).toHaveTextContent("context");
  });

  it("formats __running__ group summary honestly without double-counting overlapping active+live or chains", () => {
    const preview = buildSyntheticPreviewPayload();
    const s = preview.tree[0].children[0].row!;
    // F1-like group: 3 active, 0 open-only, 8 sessions incl. descendants, 2 direct roots
    const f1Group: TreeNode = {
      iid: "group:__running__",
      kind: "group",
      key: "__running__",
      title: null,
      row: null,
      children: [preview.tree[0].children[0], preview.tree[0].children[1]],
      stats: {
        sessions: 8,
        active: 3,
        live: 3,
        recent: 0,
        subagents: 6,
        subagents_running: 1,
        own_tokens: 654_000,
        subtree_tokens: 654_000,
        measurable: 8,
        latest: preview.collected_at,
        earliest: preview.collected_at - 3600,
      },
      context: false,
      orphan: false,
      segment: null,
    };
    expect(countOpenNonActiveSessions(f1Group)).toBe(0);
    expect(formatRunningGroupSummary(f1Group)).toBe("3 running · 8 sessions incl. descendants");

    // Open-only session (live=true, status=idle) inside a chain must be counted ONCE, never twice
    const openSession = { ...s, id: "open-1", status: "idle" as const, live: true };
    const chainWithOpen: TreeNode = {
      iid: "group:__running__",
      kind: "group",
      key: "__running__",
      title: null,
      row: null,
      children: [
        {
          iid: "chain:open",
          kind: "chain",
          key: "open-1",
          title: "Open Chain",
          row: openSession,
          children: [
            {
              iid: "seg:open-1",
              kind: "session",
              key: "open-1",
              title: null,
              row: openSession,
              children: [],
              stats: f1Group.stats,
              context: false,
              orphan: false,
              segment: [1, 1],
            },
          ],
          stats: { ...f1Group.stats, sessions: 1, active: 0, live: 1 },
          context: false,
          orphan: false,
          segment: null,
        },
      ],
      stats: { ...f1Group.stats, sessions: 1, active: 0, live: 1 },
      context: false,
      orphan: false,
      segment: null,
    };
    expect(countOpenNonActiveSessions(chainWithOpen)).toBe(1);
    expect(formatRunningGroupSummary(chainWithOpen)).toBe("1 open");
  });

  it("re-measures row heights cleanly when compact mode and ui_scale change", () => {
    const preview = buildSyntheticPreviewPayload();
    const { rerender } = render(
      <TreeHarness
        tree={preview.tree}
        nowSec={preview.collected_at}
        sourceColors={preview.source_colors}
        compact={false}
        uiScale={1.0}
      />,
    );
    const normalRow = screen.getByText("RUNNING & OPEN").closest('[role="row"]') as HTMLElement;
    expect(normalRow.style.height).toBe("34px");

    rerender(
      <TreeHarness
        tree={preview.tree}
        nowSec={preview.collected_at}
        sourceColors={preview.source_colors}
        compact={true}
        uiScale={1.0}
      />,
    );
    const compactRow = screen.getByText("RUNNING & OPEN").closest('[role="row"]') as HTMLElement;
    expect(compactRow.style.height).toBe("28px");

    rerender(
      <TreeHarness
        tree={preview.tree}
        nowSec={preview.collected_at}
        sourceColors={preview.source_colors}
        compact={false}
        uiScale={1.5}
      />,
    );
    const scaledRow = screen.getByText("RUNNING & OPEN").closest('[role="row"]') as HTMLElement;
    expect(scaledRow.style.height).toBe("51px");
  });
});
