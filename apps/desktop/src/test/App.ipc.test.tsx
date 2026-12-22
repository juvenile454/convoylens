import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { buildSyntheticPreviewPayload } from "../lib/syntheticPreview";
import type { AppSettings, ViewPayload, ViewState } from "../lib/types";

const invokeMock = vi.fn();
const listenMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (...args: unknown[]) => listenMock(...args),
}));

import App from "../App";

function defaultSettings(): AppSettings {
  return {
    view: {
      search: "",
      period: "all",
      source: "all",
      project: null,
      model: null,
      channel: null,
      group_by: "source",
    },
    show_task_labels: true,
    timeline: true,
    timeline_window: 21_600,
    notify: true,
    sort: ["latest", true],
    columns: {},
    layout: {
      v: 2,
      sidebar: true,
      inspector: true,
      inspector_width: 390,
      timeline_height: 196,
    },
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

function payloadForSource(source: string, fingerprint: string): ViewPayload {
  const base = buildSyntheticPreviewPayload();
  if (source === "all") return { ...base, fingerprint };
  return {
    ...base,
    fingerprint,
    filtered_count: source === "Claude Code" ? 2 : 1,
    filtered_subagents: source === "Claude Code" ? 1 : 0,
  };
}

describe("App Tauri IPC resilience & race conditions", () => {
  beforeEach(() => {
    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
    invokeMock.mockReset();
    listenMock.mockReset();
    listenMock.mockResolvedValue(() => {});
  });

  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it("ignores stale out-of-order query_view responses", async () => {
    const slowCodex = deferred<ViewPayload>();
    const fastClaude = deferred<ViewPayload>();

    invokeMock.mockImplementation((cmd: string, args?: Record<string, unknown>) => {
      if (cmd === "app_version") return Promise.resolve("0.1.0-test");
      if (cmd === "get_settings") return Promise.resolve(defaultSettings());
      if (cmd === "query_view") {
        const view = args?.view as ViewState;
        if (view.source === "Codex") return slowCodex.promise;
        if (view.source === "Claude Code") return fastClaude.promise;
        return Promise.resolve(payloadForSource("all", "0000000000000001"));
      }
      return Promise.resolve(undefined);
    });

    render(<App />);

    // Initial load settles (no synthetic preview badge in Tauri mode)
    await waitFor(() => expect(screen.getByText("View Summary")).toBeInTheDocument());
    expect(screen.queryByText("SYNTHETIC PREVIEW")).not.toBeInTheDocument();

    // Trigger slow Codex filter first, then fast Claude Code filter second
    fireEvent.click(screen.getByRole("button", { name: /^Codex\s+\d+$/ }));
    fireEvent.click(screen.getByRole("button", { name: /^Claude Code\s+\d+$/ }));

    await act(async () => {
      fastClaude.resolve(payloadForSource("Claude Code", "00000000000000c1"));
      await Promise.resolve();
    });

    expect(screen.getByText("Source: Claude Code")).toBeInTheDocument();
    await waitFor(() =>
      expect(screen.getByText(/2 sessions · 1 subagent/)).toBeInTheDocument(),
    );

    // Stale slower Codex response resolves AFTER Claude Code — must be dropped!
    await act(async () => {
      slowCodex.resolve(payloadForSource("Codex", "00000000000000c2"));
      await Promise.resolve();
    });

    // Claude Code counts remain intact (NOT overwritten by stale Codex payload)
    expect(screen.getByText("Source: Claude Code")).toBeInTheDocument();
    expect(screen.getByText(/2 sessions · 1 subagent/)).toBeInTheDocument();
  });

  it("shows a recoverable error screen with Retry when initial query_view fails", async () => {
    let attempts = 0;
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "app_version") return Promise.resolve("0.1.0-test");
      if (cmd === "get_settings") return Promise.resolve(defaultSettings());
      if (cmd === "query_view") {
        attempts += 1;
        if (attempts === 1) return Promise.reject(new Error("local store temporarily locked"));
        return Promise.resolve(payloadForSource("all", "0000000000000002"));
      }
      return Promise.resolve(undefined);
    });

    render(<App />);

    await waitFor(() =>
      expect(screen.getByText("Unable to load local agent sessions")).toBeInTheDocument(),
    );
    expect(screen.getByText(/local store temporarily locked/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Retry scan" }));
    await waitFor(() => expect(screen.getByText("View Summary")).toBeInTheDocument());
  });

  it("does not call save_settings_cmd on mount or settings load failure, only after user mutation", async () => {
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "app_version") return Promise.resolve("0.1.0-test");
      if (cmd === "get_settings") return Promise.reject(new Error("corrupt settings"));
      if (cmd === "query_view") {
        return Promise.resolve(payloadForSource("all", "0000000000000003"));
      }
      return Promise.resolve(undefined);
    });

    render(<App />);
    await waitFor(() => expect(screen.getByText("View Summary")).toBeInTheDocument());

    const saveCallsBefore = invokeMock.mock.calls.filter(([c]) => c === "save_settings_cmd");
    expect(saveCallsBefore).toHaveLength(0);

    // User toggles sidebar via Ctrl+B -> settings marked dirty and saved
    fireEvent.keyDown(window, { key: "b", ctrlKey: true });
    await waitFor(() => {
      const saveCalls = invokeMock.mock.calls.filter(([c]) => c === "save_settings_cmd");
      expect(saveCalls).toHaveLength(1);
    });
  });

  it("handles StrictMode toggleLivePaused with a single IPC call and refreshes on sessions:updated", async () => {
    let onEvent: ((ev: { payload: string }) => void) | null = null;
    listenMock.mockImplementation((_eventName: string, cb: (ev: { payload: string }) => void) => {
      onEvent = cb;
      return Promise.resolve(() => {
        if (onEvent === cb) onEvent = null;
      });
    });

    let queryCount = 0;
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "app_version") return Promise.resolve("0.1.0-test");
      if (cmd === "get_settings") return Promise.resolve(defaultSettings());
      if (cmd === "set_live_paused") return Promise.resolve(undefined);
      if (cmd === "query_view") {
        queryCount += 1;
        return Promise.resolve(payloadForSource("all", `000000000000000${queryCount}`));
      }
      return Promise.resolve(undefined);
    });

    render(
      <StrictMode>
        <App />
      </StrictMode>,
    );

    await waitFor(() => expect(screen.getByText("View Summary")).toBeInTheDocument());
    const initialQueries = queryCount;

    // Emit live sessions:updated event with a new fingerprint
    await act(async () => {
      onEvent?.({ payload: "ffffffffffffffff" });
      await Promise.resolve();
    });

    await waitFor(() => expect(queryCount).toBeGreaterThan(initialQueries));

    // Toggle auto-refresh pause under StrictMode — must invoke set_live_paused exactly once!
    fireEvent.click(screen.getByRole("button", { name: "Auto-refresh on" }));
    await waitFor(() => {
      const pauseCalls = invokeMock.mock.calls.filter(([c]) => c === "set_live_paused");
      expect(pauseCalls).toHaveLength(1);
      expect(pauseCalls[0][1]).toEqual({ paused: true });
    });
  });

  describe("export_view backend IPC contract", () => {
    function mockExport(result: () => Promise<unknown>) {
      invokeMock.mockImplementation((cmd: string) => {
        if (cmd === "app_version") return Promise.resolve("0.1.0-test");
        if (cmd === "get_settings") return Promise.resolve(defaultSettings());
        if (cmd === "export_view") return result();
        if (cmd === "query_view") {
          return Promise.resolve(payloadForSource("all", "00000000000000e1"));
        }
        return Promise.resolve(undefined);
      });
    }

    async function clickExportCsv() {
      render(<App />);
      await waitFor(() => expect(screen.getByText("View Summary")).toBeInTheDocument());
      fireEvent.click(screen.getByRole("button", { name: /^Export/ }));
      fireEvent.click(screen.getByRole("menuitem", { name: "Export CSV…" }));
    }

    it("invokes export_view without a path and toasts the exported row count", async () => {
      mockExport(() => Promise.resolve(4));
      await clickExportCsv();

      await waitFor(() => expect(screen.getByText(/Exported 4 rows \(CSV\)/)).toBeInTheDocument());
      const calls = invokeMock.mock.calls.filter(([c]) => c === "export_view");
      expect(calls).toHaveLength(1);
      const args = calls[0][1] as Record<string, unknown>;
      expect(Object.keys(args).sort()).toEqual(["format", "includeTaskLabels", "view"]);
      expect(args.format).toBe("csv");
      expect(args.includeTaskLabels).toBe(true);
      expect((args.view as ViewState).period).toBe("all");
    });

    it("treats a null result (dialog cancelled) as a silent no-op", async () => {
      mockExport(() => Promise.resolve(null));
      await clickExportCsv();

      await waitFor(() =>
        expect(invokeMock.mock.calls.some(([c]) => c === "export_view")).toBe(true),
      );
      await act(async () => {
        await Promise.resolve();
      });
      expect(screen.queryByText(/Exported \d+ rows/)).not.toBeInTheDocument();
      expect(screen.queryByText(/Export failed/)).not.toBeInTheDocument();
    });

    it("shows an Export failed toast when the backend rejects", async () => {
      mockExport(() => Promise.reject(new Error("refusing to write inside monitored agent dir")));
      await clickExportCsv();

      await waitFor(() =>
        expect(
          screen.getByText(/Export failed: .*refusing to write inside monitored agent dir/),
        ).toBeInTheDocument(),
      );
    });
  });

  describe("custom period IPC side-effect isolation", () => {
    it("triggers zero query_view or save_settings_cmd calls on focus/typing/blur/Escape and commits once on Apply 12", async () => {
      invokeMock.mockImplementation((cmd: string, args?: Record<string, unknown>) => {
        if (cmd === "app_version") return Promise.resolve("0.1.0-test");
        if (cmd === "get_settings") return Promise.resolve(defaultSettings());
        if (cmd === "query_view") {
          const v = args?.view as ViewState;
          const base = buildSyntheticPreviewPayload();
          const count = v.period === "custom" && v.custom_hours === 12 ? 78 : 99;
          return Promise.resolve({
            ...base,
            total_sessions: 99,
            filtered_count: count,
            facets: {
              ...base.facets,
              period: { live: 3, "1h": 12, "24h": 95, "7d": 99, custom: 78, all: 99 },
            },
          });
        }
        return Promise.resolve(undefined);
      });

      render(<App />);
      await waitFor(() =>
        expect(screen.getAllByText(/99 sessions/).length).toBeGreaterThanOrEqual(1),
      );

      const queriesBefore = invokeMock.mock.calls.filter(([c]) => c === "query_view").length;
      const savesBefore = invokeMock.mock.calls.filter(([c]) => c === "save_settings_cmd").length;

      // Open PeriodSelector -> Custom… -> focus -> type -> blur -> Escape
      fireEvent.click(screen.getByRole("button", { name: "Period: All time" }));
      fireEvent.click(screen.getByRole("button", { name: /Custom…/ }));
      const hoursInput = screen.getByLabelText("Custom period hours");
      fireEvent.focus(hoursInput);
      fireEvent.change(hoursInput, { target: { value: "12" } });
      fireEvent.blur(hoursInput);
      fireEvent.keyDown(hoursInput, { key: "Escape" });

      // Wait longer than settings debounce (300ms)
      await new Promise((r) => setTimeout(r, 380));
      expect(invokeMock.mock.calls.filter(([c]) => c === "query_view").length).toBe(queriesBefore);
      expect(invokeMock.mock.calls.filter(([c]) => c === "save_settings_cmd").length).toBe(savesBefore);
      expect(screen.getAllByText(/99 sessions/).length).toBeGreaterThanOrEqual(1);

      // Now explicitly Apply 12 -> exactly one query_view with custom_hours: 12
      fireEvent.click(screen.getByRole("button", { name: "Period: All time" }));
      fireEvent.click(screen.getByRole("button", { name: /Custom…/ }));
      fireEvent.change(screen.getByLabelText("Custom period hours"), { target: { value: "12" } });
      fireEvent.click(screen.getByRole("button", { name: "Apply" }));

      await waitFor(() =>
        expect(screen.getAllByText(/78 sessions/).length).toBeGreaterThanOrEqual(1),
      );
      const queriesAfter = invokeMock.mock.calls.filter(([c]) => c === "query_view");
      expect(queriesAfter.length).toBe(queriesBefore + 1);
      const lastView = (queriesAfter[queriesAfter.length - 1][1] as { view: ViewState }).view;
      expect(lastView.period).toBe("custom");
      expect(lastView.custom_hours).toBe(12);
    });

    it("Clear filters keeps period, group_by, and sort unchanged while clearing attribute filters & search", async () => {
      invokeMock.mockImplementation((cmd: string) => {
        if (cmd === "app_version") return Promise.resolve("0.1.0-test");
        if (cmd === "get_settings") {
          const s = defaultSettings();
          s.view.period = "custom";
          s.view.custom_hours = 12;
          s.view.source = "Codex";
          s.view.group_by = "project";
          return Promise.resolve(s);
        }
        if (cmd === "query_view") {
          return Promise.resolve(payloadForSource("Codex", "00000000000000f2"));
        }
        return Promise.resolve(undefined);
      });

      render(<App />);
      await waitFor(() => expect(screen.getByText("Source: Codex")).toBeInTheDocument());
      expect(screen.getByRole("button", { name: "Period: Last 12 hours" })).toBeInTheDocument();

      fireEvent.click(screen.getByRole("button", { name: "Clear filters" }));

      await waitFor(() => expect(screen.queryByText("Source: Codex")).not.toBeInTheDocument());
      const queries = invokeMock.mock.calls.filter(([c]) => c === "query_view");
      const lastView = (queries[queries.length - 1][1] as { view: ViewState }).view;
      expect(lastView.source).toBe("all");
      expect(lastView.search).toBe("");
      expect(lastView.period).toBe("custom");
      expect(lastView.custom_hours).toBe(12);
      expect(lastView.group_by).toBe("project");
    });

    it("hides task_label marker across SessionTree, Inspector, and Timeline when Show task labels is toggled off", async () => {
      const MARKER = "UNIQUE_TASK_LABEL_ONLY_MARKER_777";
      const base = buildSyntheticPreviewPayload();
      const firstRoot = base.tree[0].children[0];
      const patchedChild = {
        ...firstRoot.children[0],
        title: null,
        row: {
          ...firstRoot.children[0].row!,
          title: null,
          agent_name: null,
          task_label: MARKER,
        },
      };
      const patchedRoot = {
        ...firstRoot,
        title: null,
        row: {
          ...firstRoot.row!,
          title: null,
          agent_name: null,
          task_label: MARKER,
        },
        children: [patchedChild],
      };
      const payload: ViewPayload = {
        ...base,
        tree: [
          {
            ...base.tree[0],
            children: [patchedRoot, ...base.tree[0].children.slice(1)],
          },
          ...base.tree.slice(1),
        ],
      };

      invokeMock.mockImplementation((cmd: string) => {
        if (cmd === "app_version") return Promise.resolve("0.1.0-test");
        if (cmd === "get_settings") return Promise.resolve(defaultSettings());
        if (cmd === "query_view") return Promise.resolve(payload);
        return Promise.resolve(undefined);
      });

      render(<App testContainerSize={{ width: 1480, height: 880 }} />);
      await waitFor(() => expect(screen.getAllByText(MARKER).length).toBeGreaterThanOrEqual(1));

      // Disable task labels via View -> Show task labels
      fireEvent.click(screen.getByRole("button", { name: "View" }));
      fireEvent.click(screen.getByRole("menuitemcheckbox", { name: /Show task labels/i }));

      // Marker must not appear anywhere in visible DOM text or title attributes
      expect(screen.queryByText(new RegExp(MARKER))).not.toBeInTheDocument();
      const withTitle = document.querySelectorAll(`[title*="${MARKER}"]`);
      expect(withTitle.length).toBe(0);
      const withAriaLabel = document.querySelectorAll(`[aria-label*="${MARKER}"]`);
      expect(withAriaLabel.length).toBe(0);
    });

    it("navigates to Sources pricing section from StatusBar and Palette without invoking refresh_prices", async () => {
      const base = buildSyntheticPreviewPayload();
      const payload: ViewPayload = {
        ...base,
        pricing_status: { model_count: 0, age_days: null, stale: false },
      };
      invokeMock.mockImplementation((cmd: string) => {
        if (cmd === "app_version") return Promise.resolve("0.1.0-test");
        if (cmd === "get_settings") return Promise.resolve(defaultSettings());
        if (cmd === "query_view") return Promise.resolve(payload);
        return Promise.resolve(undefined);
      });

      render(<App testContainerSize={{ width: 1480, height: 880 }} />);
      await waitFor(() => expect(screen.getByRole("button", { name: "Estimates off" })).toBeInTheDocument());

      fireEvent.click(screen.getByRole("button", { name: "Estimates off" }));
      expect(screen.getByText("OpenRouter Price Catalog")).toBeInTheDocument();

      // Also check via Command Palette
      fireEvent.keyDown(window, { key: "k", ctrlKey: true });
      fireEvent.change(screen.getByLabelText("Command palette search"), {
        target: { value: "OpenRouter" },
      });
      fireEvent.click(screen.getByRole("option", { name: /OpenRouter price catalog/i }));

      expect(invokeMock.mock.calls.filter(([c]) => c === "refresh_prices")).toHaveLength(0);
    });

    it("handles export formats, zero-row export, cancel, sanitized error, and single in-flight guard on Refresh Prices double-click", async () => {
      const base = buildSyntheticPreviewPayload();
      let resolvePrice: ((v: unknown) => void) | null = null;
      let exportOutcome: "zero" | "cancel" | "error" | "ok" = "zero";

      invokeMock.mockImplementation((cmd: string) => {
        if (cmd === "app_version") return Promise.resolve("0.1.0-test");
        if (cmd === "get_settings") return Promise.resolve(defaultSettings());
        if (cmd === "query_view") return Promise.resolve(base);
        if (cmd === "refresh_prices") {
          return new Promise((res) => {
            resolvePrice = res;
          });
        }
        if (cmd === "export_view") {
          if (exportOutcome === "zero") return Promise.resolve(0);
          if (exportOutcome === "cancel") return Promise.resolve(null);
          if (exportOutcome === "error") {
            return Promise.reject(new Error("Write failed at /home/secret/out.csv"));
          }
          return Promise.resolve(42);
        }
        return Promise.resolve(undefined);
      });

      render(<App testContainerSize={{ width: 1480, height: 880 }} />);
      await waitFor(() => expect(screen.getByText("View Summary")).toBeInTheDocument());

      // Export CSV returning 0 rows shows honest 0-row confirmation
      fireEvent.click(screen.getByRole("button", { name: "Export" }));
      fireEvent.click(screen.getByRole("menuitem", { name: "Export CSV…" }));
      await waitFor(() => expect(screen.getByText("Exported 0 rows (CSV)")).toBeInTheDocument());

      // Export JSON cancelled (null) produces NO new success toast
      exportOutcome = "cancel";
      fireEvent.click(screen.getByRole("button", { name: "Export" }));
      fireEvent.click(screen.getByRole("menuitem", { name: "Export JSON…" }));
      await waitFor(() => {
        expect(invokeMock.mock.calls.filter(([c]) => c === "export_view")).toHaveLength(2);
      });
      expect(screen.queryByText(/Exported.*JSON/)).not.toBeInTheDocument();

      // Export failure sanitizes private path
      exportOutcome = "error";
      fireEvent.click(screen.getByRole("button", { name: "Export" }));
      fireEvent.click(screen.getByRole("menuitem", { name: "Export CSV…" }));
      await waitFor(() =>
        expect(screen.getByText(/Export failed:.*~\/out\.csv/)).toBeInTheDocument(),
      );

      // Refresh Prices double-click fires refresh_prices EXACTLY ONCE while in flight
      fireEvent.click(screen.getByRole("button", { name: "Sources" }));
      const refreshBtn = screen.getByRole("button", { name: "Refresh Prices" });
      fireEvent.click(refreshBtn);
      fireEvent.click(refreshBtn);
      expect(invokeMock.mock.calls.filter(([c]) => c === "refresh_prices")).toHaveLength(1);
      resolvePrice!({ model_count: 180, age_days: 0, stale: false });
      await waitFor(() =>
        expect(screen.getByText("Loaded 180 OpenRouter models")).toBeInTheDocument(),
      );
    });

    it("opens a single export at a time, forwards the task-label preference, and exports the confirmed filter state while a search is pending", async () => {
      const base = buildSyntheticPreviewPayload();
      const settings = { ...defaultSettings(), show_task_labels: false };
      let pendingExport = deferred<number | null>();

      invokeMock.mockImplementation((cmd: string) => {
        if (cmd === "app_version") return Promise.resolve("0.1.0-test");
        if (cmd === "get_settings") return Promise.resolve(settings);
        if (cmd === "query_view") return Promise.resolve(base);
        if (cmd === "export_view") return pendingExport.promise;
        return Promise.resolve(undefined);
      });
      const exportCalls = () => invokeMock.mock.calls.filter(([c]) => c === "export_view");

      render(<App testContainerSize={{ width: 1480, height: 880 }} />);
      await waitFor(() => expect(screen.getByText("View Summary")).toBeInTheDocument());

      // Two export requests while the first dialog is still open -> exactly one backend call
      fireEvent.click(screen.getByRole("button", { name: "Export" }));
      fireEvent.click(screen.getByRole("menuitem", { name: "Export CSV…" }));
      fireEvent.click(screen.getByRole("button", { name: "Export" }));
      fireEvent.click(screen.getByRole("menuitem", { name: "Export CSV…" }));
      expect(exportCalls()).toHaveLength(1);
      expect(exportCalls()[0][1]).toMatchObject({ format: "csv", includeTaskLabels: false });
      await act(async () => pendingExport.resolve(1));
      await waitFor(() => expect(screen.getByText("Exported 1 row (CSV)")).toBeInTheDocument());

      // Typed but not yet debounced search: export uses the confirmed (empty) search and says so
      pendingExport = deferred<number | null>();
      fireEvent.change(screen.getByLabelText("Search sessions"), { target: { value: "pending-q" } });
      fireEvent.click(screen.getByRole("button", { name: "Export" }));
      fireEvent.click(screen.getByRole("menuitem", { name: "Export JSON…" }));
      expect(exportCalls()).toHaveLength(2);
      const jsonArgs = exportCalls()[1][1] as { view: ViewState; format: string };
      expect(jsonArgs.format).toBe("json");
      expect(jsonArgs.view.search).toBe("");
      await act(async () => pendingExport.resolve(5));
      await waitFor(() =>
        expect(screen.getByText("Exported 5 rows (JSON) (confirmed filters)")).toBeInTheDocument(),
      );

      // Re-enable task labels -> next export forwards includeTaskLabels: true
      pendingExport = deferred<number | null>();
      fireEvent.click(screen.getByRole("button", { name: "View" }));
      fireEvent.click(screen.getByRole("menuitemcheckbox", { name: /Show task labels/i }));
      fireEvent.click(screen.getByRole("button", { name: "Export" }));
      fireEvent.click(screen.getByRole("menuitem", { name: "Export CSV…" }));
      expect(exportCalls()).toHaveLength(3);
      expect(exportCalls()[2][1]).toMatchObject({ format: "csv", includeTaskLabels: true });
      await act(async () => pendingExport.resolve(null));
    });
  });
});
