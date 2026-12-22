import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  computeSessionColumns,
  computeWorkspaceLayout,
  normalizeInspectorWidth,
} from "../lib/layout";
import { buildSyntheticPreviewPayload } from "../lib/syntheticPreview";
import type { AppSettings, ViewPayload } from "../lib/types";

const invokeMock = vi.fn();
const listenMock = vi.fn();

vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));

vi.mock("@tauri-apps/api/event", () => ({
  listen: (...args: unknown[]) => listenMock(...args),
}));

import App from "../App";

function makeSettings(overrides?: Partial<AppSettings>): AppSettings {
  return {
    view: {
      search: "",
      period: "24h",
      source: "all",
      project: null,
      model: null,
      channel: null,
      group_by: "source",
    },
    show_task_labels: true,
    timeline: true,
    timeline_window: 21_600,
    notify: false,
    sort: ["latest", true],
    columns: {},
    layout: {
      v: 2,
      sidebar: true,
      inspector: true,
      inspector_width: 380,
      timeline_height: 210,
    },
    ui_scale: 1.0,
    compact: false,
    ...overrides,
  };
}

describe("Adaptive workspace layout, container thresholds & modal drawer behavior", () => {
  it("computes exact docking thresholds for sidebar, inspector (368/380/390), and extreme widths", () => {
    const basePrefs = {
      sidebar: true,
      inspector: true,
      inspectorWidth: 368,
      timeline: true,
      timelineHeight: 208,
    };

    // Sidebar threshold at 100%: 212 + 720 = 932
    expect(
      computeWorkspaceLayout({
        activeView: "sessions",
        containerWidth: 931,
        containerHeight: 700,
        uiScale: 1.0,
        prefs: basePrefs,
        activeOverlay: "none",
      }).sidebarMode,
    ).toBe("overlay-closed");
    expect(
      computeWorkspaceLayout({
        activeView: "sessions",
        containerWidth: 932,
        containerHeight: 700,
        uiScale: 1.0,
        prefs: basePrefs,
        activeOverlay: "none",
      }).sidebarMode,
    ).toBe("docked");

    // Inspector threshold with sidebar docked: 212 + 720 + inspectorWidth
    for (const w of [368, 380, 390]) {
      const exact = 212 + 720 + w;
      const below = computeWorkspaceLayout({
        activeView: "sessions",
        containerWidth: exact - 1,
        containerHeight: 800,
        uiScale: 1.0,
        prefs: { ...basePrefs, inspectorWidth: w },
        activeOverlay: "none",
      });
      const at = computeWorkspaceLayout({
        activeView: "sessions",
        containerWidth: exact,
        containerHeight: 800,
        uiScale: 1.0,
        prefs: { ...basePrefs, inspectorWidth: w },
        activeOverlay: "none",
      });
      expect(below.inspectorMode, `width=${w} below`).toBe("overlay-closed");
      expect(below.sidebarMode, `width=${w} below sidebar`).toBe("docked");
      expect(at.inspectorMode, `width=${w} at`).toBe("docked");
      expect(at.sidebarMode, `width=${w} at sidebar`).toBe("docked");
    }

    // Manually hidden sidebar frees space so inspector docks at 1280px
    const noSidebar1280 = computeWorkspaceLayout({
      activeView: "sessions",
      containerWidth: 1280,
      containerHeight: 720,
      uiScale: 1.0,
      prefs: { ...basePrefs, sidebar: false, inspectorWidth: 380 },
      activeOverlay: "none",
    });
    expect(noSidebar1280.sidebarMode).toBe("hidden");
    expect(noSidebar1280.inspectorMode).toBe("docked");

    // Projects and Analytics never reserve an invisible inspector slot
    const proj1100 = computeWorkspaceLayout({
      activeView: "projects",
      containerWidth: 1100,
      containerHeight: 650,
      uiScale: 1.0,
      prefs: basePrefs,
      activeOverlay: "none",
    });
    expect(proj1100.sidebarMode).toBe("docked");
    expect(proj1100.inspectorMode).toBe("hidden");
    expect(proj1100.mainWidth).toBe(1100 - 212);

    // Invalid/extreme inspector_width values clamp safely without breaking layout
    expect(normalizeInspectorWidth(null, 1.0, 1480)).toBe(368);
    expect(normalizeInspectorWidth(-100, 1.0, 1480)).toBe(368);
    expect(normalizeInspectorWidth(Number.NaN, 1.0, 1480)).toBe(368);
    expect(normalizeInspectorWidth(2000, 1.0, 1480)).toBe(480);
    expect(normalizeInspectorWidth(50, 1.0, 1480)).toBe(300);
  });

  it("drops SessionTree columns in priority order (Duration+Sub -> Model) while always keeping Session, Last, Tokens, Context", () => {
    const full = computeSessionColumns(900, 1.0);
    expect(full.tier).toBe("full");
    expect(full.columns.map((c) => c.id)).toEqual([
      "title",
      "model",
      "latest",
      "duration",
      "sub",
      "tokens",
      "context",
    ]);

    const mid = computeSessionColumns(640, 1.0);
    expect(mid.tier).toBe("with-model");
    expect(mid.columns.map((c) => c.id)).toEqual(["title", "model", "latest", "tokens", "context"]);
    expect(mid.hiddenColumns).toEqual(["duration", "sub"]);

    const narrow = computeSessionColumns(480, 1.0);
    expect(narrow.tier).toBe("core");
    expect(narrow.columns.map((c) => c.id)).toEqual(["title", "latest", "tokens", "context"]);
    expect(narrow.hiddenColumns).toEqual(["model", "duration", "sub"]);
  });

  it("remains stable across 10 consecutive evaluations and round-trip resize 1480 -> 1280 -> 900 -> 1480", () => {
    const prefs = {
      sidebar: true,
      inspector: true,
      inspectorWidth: 380,
      timeline: true,
      timelineHeight: 210,
    };
    const snapshots = Array.from({ length: 10 }, () =>
      computeWorkspaceLayout({
        activeView: "sessions",
        containerWidth: 1280,
        containerHeight: 720,
        uiScale: 1.0,
        prefs,
        activeOverlay: "none",
      }),
    );
    for (const s of snapshots) {
      expect(s).toEqual(snapshots[0]);
    }

    const { rerender } = render(<App testContainerSize={{ width: 1480, height: 880 }} />);
    expect(screen.getByRole("complementary", { name: "View summary" })).toBeInTheDocument();
    expect(screen.getByRole("complementary", { name: "Filters" })).toBeInTheDocument();

    // Shrink to 1280x720: sidebar stays docked, inspector becomes temporary (NOT auto-opened modal!)
    rerender(<App testContainerSize={{ width: 1280, height: 720 }} />);
    expect(screen.getByRole("complementary", { name: "Filters" })).toBeInTheDocument();
    expect(screen.queryByRole("complementary", { name: "View summary" })).not.toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "View summary" })).toBeInTheDocument();

    // Shrink to 900x580: both sidebar and inspector become temporary overlays (closed)
    rerender(<App testContainerSize={{ width: 900, height: 580 }} />);
    expect(screen.queryByRole("complementary", { name: "Filters" })).not.toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: /^Filters/ })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "View summary" })).toBeInTheDocument();

    // Restore to 1480x880: both docked panels return automatically
    rerender(<App testContainerSize={{ width: 1480, height: 880 }} />);
    expect(screen.getByRole("complementary", { name: "Filters" })).toBeInTheDocument();
    expect(screen.getByRole("complementary", { name: "View summary" })).toBeInTheDocument();
  });

  describe("Tauri IPC settings non-mutation under automatic layout & temporary drawers", () => {
    beforeEach(() => {
      (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
      invokeMock.mockReset();
      listenMock.mockReset();
      listenMock.mockResolvedValue(() => {});
      const payload: ViewPayload = buildSyntheticPreviewPayload();
      invokeMock.mockImplementation((cmd: string) => {
        if (cmd === "app_version") return Promise.resolve("0.1.0-test");
        if (cmd === "get_settings") return Promise.resolve(makeSettings());
        if (cmd === "query_view") return Promise.resolve(payload);
        return Promise.resolve(undefined);
      });
    });

    afterEach(() => {
      delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
    });

    it("never calls save_settings_cmd for automatic collapse, temporary drawer open/close, or view-scoped shortcuts", async () => {
      const { rerender } = render(<App testContainerSize={{ width: 1480, height: 880 }} />);
      await waitFor(() =>
        expect(screen.getByRole("complementary", { name: "View summary" })).toBeInTheDocument(),
      );

      // Resize down to 900x580 (auto-collapses sidebar, inspector, and timeline)
      rerender(<App testContainerSize={{ width: 900, height: 580 }} />);
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

      // Open temporary Filters drawer via button, close via Escape
      fireEvent.click(screen.getByRole("button", { name: /^Filters/ }));
      expect(screen.getByRole("dialog", { name: "Filters" })).toBeInTheDocument();
      fireEvent.keyDown(window, { key: "Escape" });
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

      // Open temporary Inspector drawer via Ctrl+I, close via Escape
      fireEvent.keyDown(window, { key: "i", ctrlKey: true });
      expect(screen.getByRole("dialog", { name: "View summary" })).toBeInTheDocument();
      fireEvent.keyDown(window, { key: "Escape" });
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

      // Toggle auto-collapsed Timeline temporarily via Ctrl+T
      fireEvent.keyDown(window, { key: "t", ctrlKey: true });
      fireEvent.keyDown(window, { key: "t", ctrlKey: true });

      // Switch to Sources: Ctrl+B, Ctrl+I, Ctrl+T are unavailable and must be no-ops
      fireEvent.click(screen.getByRole("button", { name: "Sources" }));
      fireEvent.keyDown(window, { key: "b", ctrlKey: true });
      fireEvent.keyDown(window, { key: "i", ctrlKey: true });
      fireEvent.keyDown(window, { key: "t", ctrlKey: true });

      // Wait past the 300ms save debounce
      await new Promise((r) => setTimeout(r, 380));
      const saveCalls = invokeMock.mock.calls.filter(([c]) => c === "save_settings_cmd");
      expect(saveCalls).toHaveLength(0);
    });
  });
});
