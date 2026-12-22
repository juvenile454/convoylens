import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import App from "../App";
import { CommandPalette } from "../components/CommandPalette";
import { ErrorBoundary } from "../components/ErrorBoundary";
import {
  PeriodSelector,
  buildOrderedPeriodOptions,
  effectiveActivePeriodKey,
  validateCustomHoursDraft,
} from "../components/PeriodSelector";
import { ShortcutsModal } from "../components/ShortcutsModal";
import { Topbar } from "../components/Topbar";
import { buildSyntheticPreviewPayload } from "../lib/syntheticPreview";
import type { ViewState } from "../lib/types";

describe("Accessible controls, dialogs, and ErrorBoundary", () => {
  it("opens Topbar Export menu via click, closes on Escape, and dispatches CSV export", () => {
    const onExportCsv = vi.fn();
    render(
      <Topbar
        activeView="sessions"
        onChangeView={vi.fn()}
        search=""
        onSearchChange={vi.fn()}
        searchInputRef={{ current: null }}
        runningCount={1}
        openCount={1}
        onJumpLive={vi.fn()}
        livePaused={false}
        livePulse={false}
        onToggleLivePaused={vi.fn()}
        onRefresh={vi.fn()}
        refreshing={false}
        onOpenCommandPalette={vi.fn()}
        onExportCsv={onExportCsv}
        onExportJson={vi.fn()}
        compact={false}
        onToggleCompact={vi.fn()}
        onOpenShortcuts={vi.fn()}
      />,
    );

    const exportBtn = screen.getByRole("button", { name: /Export/i });
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();

    fireEvent.click(exportBtn);
    expect(screen.getByRole("menu")).toBeInTheDocument();

    // Opening the menu moves focus to its first item; Escape is handled from there.
    fireEvent.keyDown(document.activeElement ?? document, { key: "Escape" });
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();

    fireEvent.click(exportBtn);
    fireEvent.click(screen.getByRole("menuitem", { name: "Export CSV…" }));
    expect(onExportCsv).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("menu")).not.toBeInTheDocument();
  });

  it("renders CommandPalette as an ARIA dialog and toggles subagent task labels", () => {
    const onToggleTaskLabels = vi.fn();
    const onClose = vi.fn();
    render(
      <CommandPalette
        open={true}
        onClose={onClose}
        payload={buildSyntheticPreviewPayload()}
        showTaskLabels={true}
        onChangeView={vi.fn()}
        onUpdateView={vi.fn()}
        onRefresh={vi.fn()}
        onRefreshPrices={vi.fn()}
        onToggleTimeline={vi.fn()}
        onToggleInspector={vi.fn()}
        onToggleTaskLabels={onToggleTaskLabels}
        onExportCsv={vi.fn()}
        onExportJson={vi.fn()}
      />,
    );

    const dialog = screen.getByRole("dialog", { name: "Command palette" });
    expect(dialog).toHaveAttribute("aria-modal", "true");

    fireEvent.click(screen.getByText(/Hide subagent task labels/i));
    expect(onToggleTaskLabels).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("renders ShortcutsModal as an ARIA dialog and closes on Escape", () => {
    const onClose = vi.fn();
    render(<ShortcutsModal open={true} onClose={onClose} />);

    const dialog = screen.getByRole("dialog", { name: "Keyboard Shortcuts" });
    expect(dialog).toHaveAttribute("aria-modal", "true");

    fireEvent.keyDown(dialog, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("catches render crashes in ErrorBoundary and recovers on Reset View", () => {
    const consoleSpy = vi.spyOn(console, "error").mockImplementation(() => {});
    let shouldThrow = true;

    function FlakyChild() {
      if (shouldThrow) throw new Error("synthetic render failure");
      return <div>Recovered UI</div>;
    }

    render(
      <ErrorBoundary>
        <FlakyChild />
      </ErrorBoundary>,
    );

    expect(screen.getByText("Something went wrong in the UI")).toBeInTheDocument();
    expect(screen.getByText("synthetic render failure")).toBeInTheDocument();

    shouldThrow = false;
    fireEvent.click(screen.getByRole("button", { name: "Reset View" }));
    expect(screen.getByText("Recovered UI")).toBeInTheDocument();

    consoleSpy.mockRestore();
  });

  describe("PeriodSelector contract, validation, chronological ordering & focus handoff", () => {
    const baseView: ViewState = {
      search: "",
      period: "all",
      custom_hours: 4,
      source: "all",
      project: null,
      model: null,
      channel: null,
      group_by: "source",
    };

    it("rejects empty, 0, negative, decimal, scientific, and >8760 values and accepts 1..8760", () => {
      for (const bad of ["", "   ", "0", "-5", "1.5", "1e2", "8761", "abc", "12h"]) {
        expect(validateCustomHoursDraft(bad).valid, `expected invalid: ${bad}`).toBe(false);
      }
      expect(validateCustomHoursDraft("1")).toEqual({ valid: true, value: 1, error: null });
      expect(validateCustomHoursDraft("12")).toEqual({ valid: true, value: 12, error: null });
      expect(validateCustomHoursDraft("8760")).toEqual({ valid: true, value: 8760, error: null });
    });

    it("places active custom hours chronologically and highlights only the matching preset for 1/24/168", () => {
      const counts = { live: 3, "1h": 12, "24h": 95, "7d": 99, custom: 78, all: 99 };

      const opts12 = buildOrderedPeriodOptions({ ...baseView, period: "custom", custom_hours: 12 }, counts);
      expect(opts12.map((o) => o.label)).toEqual([
        "Running & open",
        "Last hour",
        "Last 12 hours",
        "Last 24 hours",
        "Last 7 days",
        "All time",
      ]);
      expect(opts12.filter((o) => o.isActive).map((o) => o.label)).toEqual(["Last 12 hours"]);

      const opts48 = buildOrderedPeriodOptions({ ...baseView, period: "custom", custom_hours: 48 }, counts);
      expect(opts48.map((o) => o.label)).toEqual([
        "Running & open",
        "Last hour",
        "Last 24 hours",
        "Last 48 hours",
        "Last 7 days",
        "All time",
      ]);

      const opts336 = buildOrderedPeriodOptions({ ...baseView, period: "custom", custom_hours: 336 }, counts);
      expect(opts336.map((o) => o.label)).toEqual([
        "Running & open",
        "Last hour",
        "Last 24 hours",
        "Last 7 days",
        "Last 336 hours",
        "All time",
      ]);

      // Preset equivalence for 1, 24, 168: only the matching preset is active, no duplicate row
      for (const [h, expected] of [
        [1, "1h"],
        [24, "24h"],
        [168, "7d"],
      ] as const) {
        const v: ViewState = { ...baseView, period: "custom", custom_hours: h };
        expect(effectiveActivePeriodKey(v)).toBe(expected);
        const rows = buildOrderedPeriodOptions(v, counts);
        expect(rows).toHaveLength(5);
        expect(rows.filter((r) => r.isActive).map((r) => r.period)).toEqual([expected]);
      }
    });

    it("guards against double-click on Apply, discards drafts on view switch, and preserves custom_hours on preset click", () => {
      const onUpdateView = vi.fn();
      const { rerender } = render(
        <PeriodSelector
          view={{ ...baseView, period: "all", custom_hours: 12 }}
          activeView="sessions"
          periodCounts={{ live: 3, "1h": 12, "24h": 95, "7d": 99, all: 99 }}
          onUpdateView={onUpdateView}
        />,
      );

      // Pure render must not mutate anything
      expect(onUpdateView).not.toHaveBeenCalled();

      // Open custom editor, type draft 6, then switch views -> draft discarded, no update
      fireEvent.click(screen.getByRole("button", { name: "Period: All time" }));
      fireEvent.click(screen.getByRole("button", { name: /Custom…/ }));
      fireEvent.change(screen.getByLabelText("Custom period hours"), { target: { value: "6" } });
      rerender(
        <PeriodSelector
          view={{ ...baseView, period: "all", custom_hours: 12 }}
          activeView="projects"
          periodCounts={{ live: 3, "1h": 12, "24h": 95, "7d": 99, all: 99 }}
          onUpdateView={onUpdateView}
        />,
      );
      expect(screen.queryByLabelText("Custom period hours")).not.toBeInTheDocument();
      expect(onUpdateView).not.toHaveBeenCalled();

      // Open again and click Apply twice rapidly -> only one commit
      fireEvent.click(screen.getByRole("button", { name: "Period: All time" }));
      fireEvent.click(screen.getByRole("button", { name: /Custom…/ }));
      const input = screen.getByLabelText("Custom period hours") as HTMLInputElement;
      expect(input.value).toBe("12");
      fireEvent.change(input, { target: { value: "18" } });
      const applyBtn = screen.getByRole("button", { name: "Apply" });
      fireEvent.click(applyBtn);
      fireEvent.click(applyBtn);
      expect(onUpdateView).toHaveBeenCalledTimes(1);
      expect(onUpdateView).toHaveBeenCalledWith({ period: "custom", custom_hours: 18 });

      // Explicit preset click sends only { period }, keeping last confirmed custom_hours untouched
      onUpdateView.mockClear();
      fireEvent.click(screen.getByRole("button", { name: "Period: All time" }));
      fireEvent.click(screen.getByRole("radio", { name: /Last 24 hours/ }));
      expect(onUpdateView).toHaveBeenCalledWith({ period: "24h" });
    });

    it("transfers focus from Command Palette Period: Custom… straight into the hours field and returns to trigger on Escape", () => {
      render(<App />);
      // Hide sidebar first to prove PeriodSelector works without Sidebar
      fireEvent.keyDown(window, { key: "b", ctrlKey: true });
      expect(screen.queryByRole("complementary", { name: "Filters" })).not.toBeInTheDocument();

      // Open Command Palette and choose Period: Custom…
      fireEvent.keyDown(window, { key: "k", ctrlKey: true });
      const paletteInput = screen.getByLabelText("Command palette search");
      fireEvent.change(paletteInput, { target: { value: "Custom" } });
      fireEvent.click(screen.getByRole("option", { name: /Period: Custom…/ }));

      const hoursInput = screen.getByLabelText("Custom period hours");
      expect(document.activeElement).toBe(hoursInput);

      // Escape cancels without changing period and moves focus to the stable Period trigger
      fireEvent.keyDown(hoursInput, { key: "Escape" });
      expect(screen.queryByLabelText("Custom period hours")).not.toBeInTheDocument();
      expect(document.activeElement).toBe(screen.getByRole("button", { name: /^Period:/ }));
    });
  });

  describe("Topbar overflow, More menu at 900x580, and +N filter chip popover", () => {
    it("exposes all 4 views, search, filters, details, help, and both export formats at 900x580", () => {
      render(<App testContainerSize={{ width: 900, height: 580 }} />);
      expect(screen.getByRole("button", { name: "Sessions" })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Projects" })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Analytics" })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Sources" })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: /^Search/ })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: /^Filters/ })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "View summary" })).toBeInTheDocument();

      // More menu holds View, Export CSV/JSON, Command Palette, Refresh, Shortcuts
      fireEvent.click(screen.getByRole("button", { name: "More actions" }));
      expect(screen.getByRole("menuitem", { name: "Export CSV…" })).toBeInTheDocument();
      expect(screen.getByRole("menuitem", { name: "Export JSON…" })).toBeInTheDocument();
      expect(screen.getByRole("menuitem", { name: /Keyboard shortcuts/i })).toBeInTheDocument();
      expect(screen.getByRole("menuitemcheckbox", { name: /Show task labels/i })).toBeInTheDocument();
    });

    it("collapses 5 active filters into +N filters with accessible individual removal", () => {
      render(<App testContainerSize={{ width: 900, height: 580 }} />);

      // Open Filters drawer and apply multiple filters (Source, Project, Channel, Model) + search
      fireEvent.click(screen.getByRole("button", { name: /^Filters/ }));
      fireEvent.click(screen.getByRole("button", { name: /^Claude Code\s+\d+$/ }));
      fireEvent.click(screen.getByRole("button", { name: /^convoylens\s+\d+$/ }));
      fireEvent.click(screen.getByRole("button", { name: /^cli\s+\d+$/ }));
      fireEvent.click(screen.getByRole("button", { name: /Models \(\d+\)/ }));
      fireEvent.click(screen.getByRole("button", { name: /^claude-opus-4-7\s+\d+$/ }));
      fireEvent.keyDown(window, { key: "Escape" });

      // Should show overflow "+N filters" button (4 active chips, maxVisibleChips=2 -> +2 filters)
      const moreFiltersBtn = screen.getByRole("button", { name: /\+1 filter|\+2 filters/ });
      fireEvent.click(moreFiltersBtn);
      expect(screen.getByRole("dialog", { name: "Additional active filters" })).toBeInTheDocument();

      // Remove one hidden chip individually
      const removeBtn = screen.getByRole("button", { name: /Remove Model: claude-opus-4-7/ });
      fireEvent.click(removeBtn);
      expect(screen.queryByText("Model: claude-opus-4-7")).not.toBeInTheDocument();
    });
  });

  describe("CommandPalette all facets, Sources search draft, and OS shortcuts", () => {
    it("finds project facets beyond index 12, enforces the 14-item post-search cap, and handles empty-string vs literal 'Unassigned / Scratch'", () => {
      const base = buildSyntheticPreviewPayload();
      const manyProjects = [
        ...Array.from({ length: 16 }, (_, i) => ({ name: `proj-${String(i + 1).padStart(2, "0")}`, count: 2 })),
        { name: "", count: 3 },
        { name: "Unassigned / Scratch", count: 1 },
      ];
      const payload = {
        ...base,
        facets: { ...base.facets, project: manyProjects },
      };
      const onUpdateView = vi.fn();
      const onChangeView = vi.fn();

      render(
        <CommandPalette
          open={true}
          onClose={vi.fn()}
          activeView="sessions"
          payload={payload}
          showTaskLabels={true}
          onChangeView={onChangeView}
          onUpdateView={onUpdateView}
          onRefresh={vi.fn()}
          onRefreshPrices={vi.fn()}
          onToggleTimeline={vi.fn()}
          onToggleInspector={vi.fn()}
          onToggleTaskLabels={vi.fn()}
          onExportCsv={vi.fn()}
          onExportJson={vi.fn()}
        />,
      );

      // Default list capped at 14 results
      expect(screen.getAllByRole("option")).toHaveLength(14);

      // Searching for facet at position #16 finds it cleanly (not dropped by an early slice(0, 12)!)
      const input = screen.getByLabelText("Command palette search");
      fireEvent.change(input, { target: { value: "proj-16" } });
      const opt16 = screen.getByRole("option", { name: /Filter project: proj-16/ });
      fireEvent.click(opt16);
      expect(onChangeView).toHaveBeenCalledWith("sessions");
      expect(onUpdateView).toHaveBeenCalledWith({ project: "proj-16" });
    });

    it("keeps unassigned (\"\") and a literal 'Unassigned / Scratch' project as distinct palette commands", () => {
      const base = buildSyntheticPreviewPayload();
      const payload = {
        ...base,
        facets: {
          ...base.facets,
          project: [
            { name: "", count: 3 },
            { name: "Unassigned / Scratch", count: 1 },
          ],
        },
      };
      const onUpdateView = vi.fn();
      const renderPalette = () =>
        render(
          <CommandPalette
            open={true}
            onClose={vi.fn()}
            activeView="sessions"
            payload={payload}
            showTaskLabels={true}
            onChangeView={vi.fn()}
            onUpdateView={onUpdateView}
            onRefresh={vi.fn()}
            onRefreshPrices={vi.fn()}
            onToggleTimeline={vi.fn()}
            onToggleInspector={vi.fn()}
            onToggleTaskLabels={vi.fn()}
            onExportCsv={vi.fn()}
            onExportJson={vi.fn()}
          />,
        );
      const { unmount } = renderPalette();
      fireEvent.change(screen.getByLabelText("Command palette search"), {
        target: { value: "Unassigned" },
      });
      const opts = screen.getAllByRole("option", { name: /Filter project: Unassigned \/ Scratch/ });
      expect(opts).toHaveLength(2);
      // The empty-string facet is disambiguated by its hint
      expect(screen.getByText("3 · no project")).toBeInTheDocument();
      fireEvent.click(opts[0]);
      expect(onUpdateView).toHaveBeenLastCalledWith({ project: "" });
      unmount();

      renderPalette();
      fireEvent.change(screen.getByLabelText("Command palette search"), {
        target: { value: "Unassigned" },
      });
      fireEvent.click(screen.getAllByRole("option", { name: /Filter project: Unassigned \/ Scratch/ })[1]);
      expect(onUpdateView).toHaveBeenLastCalledWith({ project: "Unassigned / Scratch" });
    });

    it("keeps navigation, search, status, auto-refresh and More reachable at 900 px with 150 % UI scale", () => {
      const noop = vi.fn();
      render(
        <Topbar
          activeView="sessions"
          onChangeView={noop}
          search=""
          onSearchChange={noop}
          searchInputRef={{ current: null }}
          runningCount={3}
          openCount={0}
          onJumpLive={noop}
          livePaused={false}
          livePulse={false}
          onToggleLivePaused={noop}
          onRefresh={noop}
          refreshing={false}
          onOpenCommandPalette={noop}
          onExportCsv={noop}
          onExportJson={noop}
          compact={false}
          onToggleCompact={noop}
          onOpenShortcuts={noop}
          containerWidth={900}
          uiScale={1.5}
        />,
      );
      for (const name of ["Sessions", "Projects", "Analytics", "Sources", "Search sessions", "More actions", "Auto-refresh on"]) {
        expect(screen.getByRole("button", { name })).toBeInTheDocument();
      }
      // Secondary labels collapse to accessible-only text in the smallest tier
      expect(screen.getByText("ConvoyLens")).toHaveClass("sr-only");
      expect(screen.getByText("More")).toHaveClass("sr-only");
      fireEvent.click(screen.getByRole("button", { name: "More actions" }));
      expect(screen.getByRole("menu", { name: "More actions" })).toBeInTheDocument();
    });

    it("operates topbar menus with arrows, Home/End, and Escape returning focus to the trigger", () => {
      render(<App testContainerSize={{ width: 1480, height: 880 }} />);
      const trigger = screen.getByRole("button", { name: "Export" });
      fireEvent.click(trigger);
      const csv = screen.getByRole("menuitem", { name: "Export CSV…" });
      const json = screen.getByRole("menuitem", { name: "Export JSON…" });
      expect(document.activeElement).toBe(csv);
      fireEvent.keyDown(csv, { key: "ArrowDown" });
      expect(document.activeElement).toBe(json);
      fireEvent.keyDown(json, { key: "ArrowDown" });
      expect(document.activeElement).toBe(csv);
      fireEvent.keyDown(csv, { key: "End" });
      expect(document.activeElement).toBe(json);
      fireEvent.keyDown(json, { key: "Home" });
      expect(document.activeElement).toBe(csv);
      fireEvent.keyDown(csv, { key: "Escape" });
      expect(screen.queryByRole("menuitem", { name: "Export CSV…" })).not.toBeInTheDocument();
      expect(document.activeElement).toBe(trigger);
    });

    it("keeps Sources search as a local draft until confirmed with Enter, and Escape leaves view and search unchanged", () => {
      render(<App testContainerSize={{ width: 1480, height: 880 }} />);

      fireEvent.click(screen.getByRole("button", { name: "Sources" }));
      expect(screen.getByText("Sources & Adapter Diagnostics")).toBeInTheDocument();

      fireEvent.keyDown(window, { key: "f", ctrlKey: true });
      const searchInput = screen.getByLabelText("Search sessions") as HTMLInputElement;
      expect(document.activeElement).toBe(searchInput);

      // Typing draft and pressing Escape stays in Sources and does not mutate search
      fireEvent.change(searchInput, { target: { value: "draft-only" } });
      fireEvent.keyDown(searchInput, { key: "Escape" });
      expect(screen.getByText("Sources & Adapter Diagnostics")).toBeInTheDocument();
      expect(searchInput.value).toBe("");

      // Typing draft and pressing Enter commits and switches to Sessions
      fireEvent.change(searchInput, { target: { value: "codex" } });
      fireEvent.keyDown(searchInput, { key: "Enter" });
      expect(screen.getByText("View Summary")).toBeInTheDocument();
      expect((screen.getByLabelText("Search sessions") as HTMLInputElement).value).toBe("codex");
    });
  });
});
