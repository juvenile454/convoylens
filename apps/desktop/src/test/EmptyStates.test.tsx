import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import App from "../App";
import { resolveViewEmptyState, sanitizeErrorMessage } from "../lib/emptyState";
import { buildSyntheticPreviewPayload } from "../lib/syntheticPreview";
import type { AppSettings, ViewPayload, ViewState } from "../lib/types";

const invokeMock = vi.fn();
const listenMock = vi.fn(() => Promise.resolve(() => {}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: () => listenMock(),
}));

function defaultSettings(): AppSettings {
  return {
    view: {
      period: "24h",
      custom_hours: 12,
      source: "all",
      project: null,
      channel: null,
      model: null,
      search: "",
      group_by: "source",
    },
    compact: false,
    timeline: true,
    timeline_window: 21_600,
    show_task_labels: true,
    notify: true,
    sort: ["latest", true],
    columns: {},
    ui_scale: 1.0,
    layout: {
      v: 2,
      sidebar: true,
      inspector: true,
      inspector_width: 368,
      timeline_height: 196,
    },
  };
}

function emptyPayload(opts: { detected?: boolean; warnings?: string[] } = {}): ViewPayload {
  const base = buildSyntheticPreviewPayload();
  return {
    ...base,
    total_sessions: 0,
    filtered_count: 0,
    filtered_subagents: 0,
    running_count: 0,
    open_count: 0,
    outside_period_hits: 0,
    tree: [],
    projects: [],
    warnings: opts.warnings ?? [],
    source_health: base.source_health.map((h, idx) => ({
      ...h,
      detected: Boolean(opts.detected && idx === 0),
      session_count: 0,
    })),
    facets: {
      source: {},
      project: [],
      channel: [],
      model: [],
      period: { live: 0, "1h": 0, "24h": 0, "7d": 0, custom: 0, all: 0 },
    },
  };
}

describe("Shared empty, error, stale-snapshot, and view-transition states", () => {
  beforeEach(() => {
    invokeMock.mockReset();
    listenMock.mockClear();
    (window as unknown as { __TAURI_INTERNALS__?: object }).__TAURI_INTERNALS__ = {};
  });

  afterEach(() => {
    delete (window as unknown as { __TAURI_INTERNALS__?: object }).__TAURI_INTERNALS__;
  });

  it("sanitizes private home paths from error strings and prioritizes empty-state rules strictly", () => {
    expect(sanitizeErrorMessage("Permission denied on /home/alice/.claude/db")).toBe(
      "Permission denied on ~/.claude/db",
    );

    const view = defaultSettings().view;
    const noStoresWarn = resolveViewEmptyState({
      payload: emptyPayload({ detected: false, warnings: ["Adapter read warning"] }),
      loadError: null,
      view,
    });
    expect(noStoresWarn.kind).toBe("no-stores");
    expect(noStoresWarn.title).toContain("warnings");

    // No effectless "All time" button when period["all"] === 0
    const noMatchesZeroAll = resolveViewEmptyState({
      payload: {
        ...emptyPayload({ detected: true }),
        total_sessions: 5,
        filtered_count: 0,
        outside_period_hits: 0,
      },
      loadError: null,
      view: { ...view, period: "24h" },
    });
    expect(noMatchesZeroAll.kind).toBe("no-matches");
    expect(noMatchesZeroAll.canExpandToAllTime).toBe(false);
  });

  it("renders dedicated first-run states (no-stores & detected-empty) without 0/0 KPIs, timeline, or fake charts", async () => {
    const noStores = emptyPayload({ detected: false });
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "app_version") return Promise.resolve("0.1.0-test");
      if (cmd === "get_settings") return Promise.resolve(defaultSettings());
      if (cmd === "query_view") return Promise.resolve(noStores);
      return Promise.resolve(undefined);
    });

    const { unmount } = render(<App testContainerSize={{ width: 1480, height: 880 }} />);
    await waitFor(() =>
      expect(screen.getByText("No local agent stores detected")).toBeInTheDocument(),
    );
    expect(screen.getByRole("button", { name: "Check sources" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Scan again" })).toBeInTheDocument();
    // Timeline, SummaryRow KPIs, and Inspector must be suppressed
    expect(screen.queryByText("Timeline")).not.toBeInTheDocument();
    expect(screen.queryByText("Recorded Cost")).not.toBeInTheDocument();

    // Switching to Projects and Analytics shows the same first-run state, never empty charts; Sources remains accessible
    fireEvent.click(screen.getByRole("button", { name: "Projects" }));
    expect(screen.getByText("No local agent stores detected")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Analytics" }));
    expect(screen.getByText("No local agent stores detected")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Check sources" }));
    expect(screen.getByText("OpenRouter Price Catalog")).toBeInTheDocument();
    unmount();

    // Detected-empty variant
    const detectedEmpty = emptyPayload({ detected: true });
    invokeMock.mockImplementation((cmd: string) => {
      if (cmd === "app_version") return Promise.resolve("0.1.0-test");
      if (cmd === "get_settings") return Promise.resolve(defaultSettings());
      if (cmd === "query_view") return Promise.resolve(detectedEmpty);
      return Promise.resolve(undefined);
    });
    render(<App testContainerSize={{ width: 1480, height: 880 }} />);
    await waitFor(() => expect(screen.getByText("No sessions collected yet")).toBeInTheDocument());
    expect(screen.queryByText("Timeline")).not.toBeInTheDocument();
  });

  it("shows singular/plural 'Show N match(es) from all time' without competing 'Show all sessions', and preserves fixed Analytics history", async () => {
    const base = buildSyntheticPreviewPayload();
    const zeroInPeriod: ViewPayload = {
      ...base,
      total_sessions: 12,
      filtered_count: 0,
      filtered_subagents: 0,
      outside_period_hits: 1,
      tree: [],
      projects: [],
    };
    const queries: ViewState[] = [];
    invokeMock.mockImplementation((cmd: string, args?: { view?: ViewState }) => {
      if (cmd === "app_version") return Promise.resolve("0.1.0-test");
      if (cmd === "get_settings") return Promise.resolve(defaultSettings());
      if (cmd === "query_view") {
        if (args?.view) queries.push(args.view);
        return Promise.resolve(args?.view?.period === "all" ? base : zeroInPeriod);
      }
      return Promise.resolve(undefined);
    });

    render(<App testContainerSize={{ width: 1480, height: 880 }} />);
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Show 1 match from all time" })).toBeInTheDocument(),
    );
    expect(screen.queryByRole("button", { name: "Show all sessions" })).not.toBeInTheDocument();

    // Analytics still shows valid 14d/28d fixed history beneath the compact notice!
    fireEvent.click(screen.getByRole("button", { name: "Analytics" }));
    expect(screen.getByRole("button", { name: "Show 1 match from all time" })).toBeInTheDocument();
    expect(screen.getByText(/Daily Token Consumption/)).toBeInTheDocument();

    // Clicking "Show 1 match from all time" changes ONLY period to "all"
    fireEvent.click(screen.getByRole("button", { name: "Show 1 match from all time" }));
    await waitFor(() => {
      expect(queries[queries.length - 1]?.period).toBe("all");
    });
  });

  it("marks last good snapshot as stale across Sessions, Projects, and Analytics when a later refresh fails, and keeps headers bound to displayed payloadView during transitions", async () => {
    const base = buildSyntheticPreviewPayload();
    let callNum = 0;
    let resolveDelayed: ((p: ViewPayload) => void) | null = null;

    invokeMock.mockImplementation(
      (cmd: string, args?: { view?: ViewState; forceRefresh?: boolean }) => {
        if (cmd === "app_version") return Promise.resolve("0.1.0-test");
        if (cmd === "get_settings") return Promise.resolve(defaultSettings());
        if (cmd === "query_view") {
          callNum += 1;
          if (callNum === 1) return Promise.resolve(base);
          if (args?.forceRefresh) {
            return Promise.reject(new Error("Read timeout on /home/bob/.codex"));
          }
          if (args?.view?.period === "7d") {
            return new Promise<ViewPayload>((res) => {
              resolveDelayed = res;
            });
          }
          return Promise.resolve(base);
        }
        return Promise.resolve(undefined);
      },
    );

    render(<App testContainerSize={{ width: 1480, height: 880 }} />);
    await waitFor(() => expect(screen.getByText("View Summary")).toBeInTheDocument());

    // Trigger manual refresh that fails -> StaleSnapshotBanner appears with sanitized path
    fireEvent.keyDown(window, { key: "F5" });
    await waitFor(() =>
      expect(
        screen.getByText(/Showing last successful snapshot — latest refresh failed:.*~\/\.codex/),
      ).toBeInTheDocument(),
    );

    // Stale banner remains visible in Projects and Analytics too
    fireEvent.click(screen.getByRole("button", { name: "Projects" }));
    expect(screen.getByText(/Showing last successful snapshot/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Analytics" }));
    expect(screen.getByText(/Showing last successful snapshot/)).toBeInTheDocument();

    // Start a delayed period change to 7d: while in flight, Analytics header MUST keep showing Last 24 hours (matching payloadView) + "Updating view…"
    fireEvent.click(screen.getByRole("button", { name: /^Period:/ }));
    fireEvent.click(screen.getByRole("radio", { name: /^Last 7 days/ }));

    expect(screen.getByText("Updating view…")).toBeInTheDocument();
    expect(screen.getByText(/reflect the selected period \(Last 24 hours\)/)).toBeInTheDocument();

    // Complete delayed response -> header updates to Last 7 days and transition notice clears
    resolveDelayed!(base);
    await waitFor(() => {
      expect(screen.queryByText("Updating view…")).not.toBeInTheDocument();
      expect(screen.getByText(/reflect the selected period \(Last 7 days\)/)).toBeInTheDocument();
    });
  });
});
