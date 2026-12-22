import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Inspector } from "../components/Inspector";
import { buildSyntheticPreviewPayload } from "../lib/syntheticPreview";
import type { AppSettings, TreeNode, ViewPayload, ViewState } from "../lib/types";
import { AnalyticsView } from "../views/AnalyticsView";

// Regression tests for interaction behaviour. Synthetic fixtures only.

const invokeMock = vi.fn();
const listenMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (...args: unknown[]) => listenMock(...args),
}));

import App from "../App";

const VIEW: ViewState = {
  search: "",
  period: "all",
  source: "all",
  project: null,
  model: null,
  channel: null,
  group_by: "source",
};

function settings(showTaskLabels: boolean): AppSettings {
  return {
    view: { ...VIEW },
    show_task_labels: showTaskLabels,
    timeline: true,
    timeline_window: 21_600,
    notify: true,
    sort: ["latest", true],
    columns: {},
    layout: { v: 2, sidebar: true, inspector: true, inspector_width: 390, timeline_height: 196 },
    ui_scale: 1.0,
    compact: false,
  };
}

function deferred<T>() {
  let resolve!: (val: T) => void;
  let reject!: (err: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function firstLeaf(nodes: TreeNode[]): TreeNode | null {
  for (const n of nodes) {
    if (n.row && n.children.length === 0) return n;
    const hit = firstLeaf(n.children);
    if (hit) return hit;
  }
  return null;
}

describe("interaction regressions", () => {
  describe("with mocked Tauri IPC", () => {
    beforeEach(() => {
      (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ = {};
      invokeMock.mockReset();
      listenMock.mockReset();
      listenMock.mockResolvedValue(() => {});
    });
    afterEach(() => {
      delete (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__;
    });

    it("never collects, renders task labels, or exports before persisted settings are loaded", async () => {
      const MARKER = "GATE_E_EARLY_LABEL_MARKER";
      const base = buildSyntheticPreviewPayload();
      const leaf = firstLeaf(base.tree)!;
      leaf.row = { ...leaf.row!, title: null, agent_name: null, task_label: MARKER };
      const pendingSettings = deferred<AppSettings>();
      invokeMock.mockImplementation((cmd: string) => {
        if (cmd === "app_version") return Promise.resolve("0.1.0-test");
        if (cmd === "get_settings") return pendingSettings.promise;
        if (cmd === "query_view") return Promise.resolve(base);
        if (cmd === "export_view") return Promise.resolve(1);
        return Promise.resolve(undefined);
      });
      const calls = (name: string) => invokeMock.mock.calls.filter(([c]) => c === name);

      render(<App testContainerSize={{ width: 1480, height: 880 }} />);
      fireEvent.keyDown(window, { key: "F5" });
      fireEvent.click(screen.getByRole("button", { name: "Export" }));
      fireEvent.click(screen.getByRole("menuitem", { name: "Export CSV…" }));
      expect(calls("query_view")).toHaveLength(0);
      expect(calls("export_view")).toHaveLength(0);
      expect(screen.queryByText(MARKER)).not.toBeInTheDocument();

      await act(async () => pendingSettings.resolve(settings(false)));
      await waitFor(() => expect(screen.getByText("View Summary")).toBeInTheDocument());
      expect(calls("query_view").length).toBeGreaterThanOrEqual(1);
      expect(screen.queryByText(MARKER)).not.toBeInTheDocument();
    });

    it("hides task labels when the settings request itself fails (IPC error)", async () => {
      invokeMock.mockImplementation((cmd: string) => {
        if (cmd === "app_version") return Promise.resolve("0.1.0-test");
        if (cmd === "get_settings") return Promise.reject(new Error("unreadable"));
        if (cmd === "query_view") return Promise.resolve(buildSyntheticPreviewPayload());
        return Promise.resolve(undefined);
      });
      render(<App testContainerSize={{ width: 1480, height: 880 }} />);
      await waitFor(() => expect(screen.getByText("View Summary")).toBeInTheDocument());
      fireEvent.click(screen.getByRole("button", { name: "View" }));
      expect(screen.getByRole("menuitemcheckbox", { name: /Show task labels/i })).toHaveAttribute(
        "aria-checked",
        "false",
      );
    });
  });

  it("moves focus into the Inspector drawer when the palette opens it, and does not restore it to the background", () => {
    render(<App testContainerSize={{ width: 900, height: 580 }} />);
    fireEvent.keyDown(window, { key: "k", ctrlKey: true });
    fireEvent.change(screen.getByLabelText("Command palette search"), {
      target: { value: "Toggle Inspector" },
    });
    fireEvent.keyDown(screen.getByLabelText("Command palette search"), { key: "Enter" });
    const drawer = screen.getByRole("dialog", { name: /View summary|Session details/ });
    expect(drawer.contains(document.activeElement)).toBe(true);
  });

  it("closes an open More menu when the palette opens on top, and Escape then closes only the palette", () => {
    render(<App testContainerSize={{ width: 900, height: 580 }} />);
    fireEvent.click(screen.getByRole("button", { name: "More actions" }));
    expect(screen.getByRole("menu", { name: "More actions" })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "k", ctrlKey: true });
    expect(screen.queryByRole("menu", { name: "More actions" })).not.toBeInTheDocument();
    const input = screen.getByLabelText("Command palette search");
    fireEvent.keyDown(input, { key: "Escape" });
    expect(screen.queryByLabelText("Command palette search")).not.toBeInTheDocument();
    // Focus returns to the persistent More trigger, never to <body>
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "More actions" }));
  });

  it("returns focus to the details trigger when a palette-opened drawer closes", () => {
    render(<App testContainerSize={{ width: 900, height: 580 }} />);
    fireEvent.keyDown(window, { key: "k", ctrlKey: true });
    fireEvent.change(screen.getByLabelText("Command palette search"), {
      target: { value: "Toggle Inspector" },
    });
    fireEvent.keyDown(screen.getByLabelText("Command palette search"), { key: "Enter" });
    const drawer = screen.getByRole("dialog", { name: /View summary|Session details/ });
    fireEvent.keyDown(drawer, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: /View summary|Session details/ })).not.toBeInTheDocument();
    expect(document.activeElement).not.toBe(document.body);
    expect(document.activeElement).toHaveAccessibleName(/View summary|details/i);
  });

  it("closes the period popover with Escape while focus is still on its trigger", () => {
    render(<App testContainerSize={{ width: 1480, height: 880 }} />);
    const trigger = screen.getByRole("button", { name: /^Period:/ });
    fireEvent.click(trigger);
    expect(screen.getByRole("dialog", { name: "Select period" })).toBeInTheDocument();
    fireEvent.keyDown(trigger, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "Select period" })).not.toBeInTheDocument();
  });

  it("derives the heatmap detail value from the current payload after a refresh", () => {
    const a = buildSyntheticPreviewPayload();
    a.heatmap = { ...a.heatmap, grid: a.heatmap.grid.map((r) => r.map(() => 0)), total_tokens: 100 };
    a.heatmap.grid[0][0] = 100;
    const b: ViewPayload = {
      ...a,
      heatmap: { ...a.heatmap, grid: a.heatmap.grid.map((r) => [...r]), total_tokens: 5 },
    };
    b.heatmap.grid[0][0] = 5;
    const props = {
      view: VIEW,
      sidebarOpen: true,
      onToggleSidebar: vi.fn(),
      onUpdateView: vi.fn(),
      onResetFilters: vi.fn(),
      onFilterSource: vi.fn(),
      onFilterProject: vi.fn(),
      onFilterModel: vi.fn(),
    };
    const { rerender } = render(<AnalyticsView payload={a} {...props} />);
    fireEvent.focus(screen.getAllByRole("gridcell")[0]);
    expect(screen.getByText(/100 tokens/)).toBeInTheDocument();
    rerender(<AnalyticsView payload={b} {...props} />);
    expect(screen.queryByText(/100 tokens/)).not.toBeInTheDocument();
    expect(screen.getByText(/5 tokens \(100\.0%\)/)).toBeInTheDocument();
  });

  it("reports measured zero tokens as measured, and a missing diff half as unknown", () => {
    const payload = buildSyntheticPreviewPayload();
    const leaf = firstLeaf(payload.tree)!;
    const node: TreeNode = {
      ...leaf,
      stats: { ...leaf.stats, own_tokens: 0 },
      row: {
        ...leaf.row!,
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        lines_added: 12,
        lines_removed: null,
      },
    };
    render(
      <Inspector
        node={node}
        payload={payload}
        nowSec={payload.collected_at}
        onClose={vi.fn()}
        onSelectIid={vi.fn()}
        onNotify={vi.fn()}
      />,
    );
    expect(screen.getByText("0 own tokens measured for this session.")).toBeInTheDocument();
    expect(screen.queryByText(/No own token measurements/)).not.toBeInTheDocument();
    expect(screen.getByText("+12 / -—")).toBeInTheDocument();
  });
});
