import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import App from "../App";
import { Inspector, classifyChildrenTab } from "../components/Inspector";
import { buildSyntheticPreviewPayload } from "../lib/syntheticPreview";
import type { TreeNode } from "../lib/types";

describe("Inspector & keyboard interactions", () => {
  it("opens session inspector details when clicking a largest-session entry and switches tabs via mouse and keyboard", () => {
    render(<App />);

    // View Summary must NOT duplicate Total Tokens / Recorded Cost KPI cards already in SummaryRow
    const aside = screen.getByRole("complementary", { name: "View summary" });
    expect(aside).not.toHaveTextContent("Recorded Cost");

    // Click a session entry (present in both Timeline and Largest Sessions)
    fireEvent.click(screen.getAllByText("Synthetic: ConvoyLens Core Engine")[0]);

    // Inspector switches from View Summary to session details
    expect(screen.queryByText("View Summary")).not.toBeInTheDocument();
    expect(screen.getByText("Token Split")).toBeInTheDocument();
    expect(screen.queryByText("Reasoning Effort")).not.toBeInTheDocument();

    // Keyboard arrow navigation across Inspector tabs (Overview -> Tokens -> Subagents -> Evidence)
    const overviewTab = screen.getByRole("tab", { name: "Overview" });
    overviewTab.focus();
    fireEvent.keyDown(overviewTab, { key: "ArrowRight" });
    expect(screen.getByRole("tab", { name: "Tokens" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByText("Per-Model Ledger (1)")).toBeInTheDocument();

    fireEvent.keyDown(screen.getByRole("tab", { name: "Tokens" }), { key: "ArrowRight" });
    expect(screen.getByRole("tab", { name: /^Subagents/ })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByText("Direct (1)")).toBeInTheDocument();
    expect(screen.getByText("Synthetic: Subagent · Allowlist Drift Scan")).toBeInTheDocument();
    expect(screen.getByText("claude-haiku-4-5")).toBeInTheDocument();
    expect(screen.getByText("19%")).toBeInTheDocument();
    expect(screen.getByTitle("Context: 38K / 200K")).toBeInTheDocument();

    // Switch to Evidence tab via keyboard End
    fireEvent.keyDown(screen.getByRole("tab", { name: /^Subagents/ }), { key: "End" });
    expect(screen.getByRole("tab", { name: "Evidence" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByText("Status Evidence")).toBeInTheDocument();
    expect(screen.getByText("Claude process PID 4242 (busy)")).toBeInTheDocument();
  });

  it("classifies direct vs subtree counts accurately (5/6 subagents, 2/8 group, mixed children, chain, bundle)", () => {
    const payload = buildSyntheticPreviewPayload();
    const baseRow = payload.tree[0].children[0].row!;

    // 1) Parent with 5 direct subagents, one of which has 1 nested grandchild (6 subagents total)
    const grandchild: TreeNode = {
      iid: "gc-1",
      kind: "session",
      key: "gc-1",
      title: null,
      row: { ...baseRow, id: "gc-1", title: "Synthetic: Grandchild", relation: "subagent" },
      children: [],
      stats: { ...payload.tree[0].children[0].stats, sessions: 1, subagents: 0 },
      context: false,
      orphan: false,
      segment: null,
    };
    const fiveDirect: TreeNode[] = Array.from({ length: 5 }, (_, i) => ({
      iid: `sub-${i}`,
      kind: "session",
      key: `sub-${i}`,
      title: null,
      row: { ...baseRow, id: `sub-${i}`, title: `Synthetic: Sub ${i + 1}`, relation: "subagent" },
      children: i === 0 ? [grandchild] : [],
      stats: { ...payload.tree[0].children[0].stats, sessions: i === 0 ? 2 : 1, subagents: i === 0 ? 1 : 0 },
      context: false,
      orphan: false,
      segment: null,
    }));
    const parent56: TreeNode = {
      iid: "parent-56",
      kind: "session",
      key: "parent-56",
      title: null,
      row: {
        ...baseRow,
        id: "parent-56",
        title: "Synthetic: Parent 5/6",
        cost_scope: "tree",
        cost_usd: 1.5,
        context_tokens: 42_000,
        context_limit: null,
      },
      children: fiveDirect,
      stats: {
        ...payload.tree[0].children[0].stats,
        sessions: 7,
        subagents: 6,
        own_tokens: 10_000,
        subtree_tokens: 40_000,
      },
      context: false,
      orphan: false,
      segment: null,
    };

    expect(classifyChildrenTab(parent56)).toEqual({
      tabLabel: "Subagents",
      heading: "Direct (5)",
      subHeading: "6 subagents total",
      isMixed: false,
    });

    const onSelectIid = vi.fn();
    const { rerender } = render(
      <Inspector
        node={parent56}
        payload={payload}
        nowSec={payload.collected_at}
        onClose={vi.fn()}
        onSelectIid={onSelectIid}
        onNotify={vi.fn()}
      />,
    );

    // Explicit tree cost scope & unknown context limit (no fabricated %)
    expect(screen.getByText("Cost (tree scope)")).toBeInTheDocument();
    expect(screen.getByText("Includes subagents")).toBeInTheDocument();
    expect(screen.getByText(/42K \(limit unknown\)/)).toBeInTheDocument();
    expect(screen.getByText("Subtree tokens: 40K")).toBeInTheDocument();

    // Children tab shows Direct (5), 6 subagents total, and keyboard-accessible nested jump
    fireEvent.click(screen.getByRole("tab", { name: /Subagents/ }));
    expect(screen.getByText("Direct (5)")).toBeInTheDocument();
    expect(screen.getAllByText("6 subagents total").length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText(/\+1 nested child · Open/)).toBeInTheDocument();
    fireEvent.click(screen.getByText("Synthetic: Sub 1"));
    expect(onSelectIid).toHaveBeenCalledWith("sub-0");

    // 2) Group with 2 root sessions and 8 sessions incl. descendants
    const group28: TreeNode = {
      iid: "group:__running__",
      kind: "group",
      key: "__running__",
      title: null,
      row: null,
      children: [parent56, payload.tree[0].children[1]],
      stats: { ...payload.tree[0].stats, sessions: 8 },
      context: false,
      orphan: false,
      segment: null,
    };
    expect(classifyChildrenTab(group28)).toEqual({
      tabLabel: "Sessions",
      heading: "Root sessions (2)",
      subHeading: "8 sessions incl. descendants",
      isMixed: false,
    });

    // 3) Mixed direct children (subagent + fork + context ancestor) -> Direct entries (n) with explicit type badges
    const mixedParent: TreeNode = {
      ...parent56,
      iid: "mixed-parent",
      children: [
        fiveDirect[0],
        {
          ...fiveDirect[1],
          iid: "fork-1",
          row: { ...baseRow, id: "fork-1", title: "Synthetic: Fork", relation: "fork" },
        },
        {
          ...fiveDirect[2],
          iid: "ctx-1",
          context: true,
          row: { ...baseRow, id: "ctx-1", title: "Synthetic: Context Ancestor", relation: null },
        },
      ],
      stats: { ...parent56.stats, subagents: 2 },
    };
    expect(classifyChildrenTab(mixedParent)).toEqual({
      tabLabel: "Children",
      heading: "Direct entries (3)",
      subHeading: "2 subagents total",
      isMixed: true,
    });

    rerender(
      <Inspector
        node={mixedParent}
        payload={payload}
        nowSec={payload.collected_at}
        onClose={vi.fn()}
        onSelectIid={onSelectIid}
        onNotify={vi.fn()}
      />,
    );
    expect(screen.getByText("Direct entries (3)")).toBeInTheDocument();
    expect(screen.getByText("fork")).toBeInTheDocument();
    expect(screen.getByText("context")).toBeInTheDocument();

    // 4) Chain & Bundle labels
    const chainNode: TreeNode = {
      ...parent56,
      kind: "chain",
      children: [fiveDirect[0], fiveDirect[1]],
      stats: { ...parent56.stats, subagents: 1 },
    };
    expect(classifyChildrenTab(chainNode)).toEqual({
      tabLabel: "Segments",
      heading: "Segments (2)",
      subHeading: "1 subagent in subtree",
      isMixed: false,
    });

    const bundleNode: TreeNode = {
      ...parent56,
      kind: "bundle",
      row: null,
      children: [fiveDirect[0], fiveDirect[1], fiveDirect[2]],
    };
    expect(classifyChildrenTab(bundleNode)).toEqual({
      tabLabel: "Runs",
      heading: "Runs (3)",
      subHeading: null,
      isMixed: false,
    });
  });

  it("shows missing selection notice and high-context jump without auto-mutating filters", () => {
    const payload = buildSyntheticPreviewPayload();
    const highCtxRow = payload.tree[0].children[0].row!;
    highCtxRow.context_tokens = 184_000;
    highCtxRow.context_limit = 200_000;
    const onSelect = vi.fn();
    const onDismiss = vi.fn();

    render(
      <Inspector
        node={null}
        missingSelectionNotice="Previously selected session is outside the current filter or period."
        onDismissMissingSelection={onDismiss}
        payload={payload}
        nowSec={payload.collected_at}
        onClose={vi.fn()}
        onSelectIid={onSelect}
        onNotify={vi.fn()}
      />,
    );

    expect(
      screen.getByText("Previously selected session is outside the current filter or period."),
    ).toBeInTheDocument();
    expect(screen.getByText(/High Context Usage/)).toBeInTheDocument();
    expect(screen.getByText("! 92%")).toBeInTheDocument();

    fireEvent.click(screen.getByText("! 92%"));
    expect(onSelect).toHaveBeenCalledWith(highCtxRow.id);

    fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(onDismiss).toHaveBeenCalledTimes(1);
  });

  it("renders Reasoning Effort detail row when present on the selected session", () => {
    render(<App />);

    fireEvent.click(screen.getAllByText("Synthetic: Codex Parser Audit")[0]);
    expect(screen.getByText("Reasoning Effort")).toBeInTheDocument();
    expect(screen.getByText("medium")).toBeInTheDocument();
  });

  it("toggles Inspector (Ctrl+I) and Timeline (Ctrl+T) via keyboard shortcuts", () => {
    render(<App />);
    expect(screen.getByText("View Summary")).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "i", ctrlKey: true });
    expect(screen.queryByText("View Summary")).not.toBeInTheDocument();

    fireEvent.keyDown(window, { key: "i", ctrlKey: true });
    expect(screen.getByText("View Summary")).toBeInTheDocument();

    fireEvent.keyDown(window, { key: "t", ctrlKey: true });
    fireEvent.keyDown(window, { key: "t", ctrlKey: true });
    expect(screen.getByText("Timeline")).toBeInTheDocument();
  });
});
