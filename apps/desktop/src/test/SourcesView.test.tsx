import { readFileSync } from "node:fs";
import { join } from "node:path";
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { buildSyntheticPreviewPayload } from "../lib/syntheticPreview";
import type {
  LocationReport,
  LocationStatus,
  SourceHealth,
  StoreReport,
  StoreStatus,
} from "../lib/types";
import {
  GROK_MISSING_USAGE_PREFIX,
  SourcesView,
  formatPathRef,
  groupWarnings,
  locationStatusView,
  originLabel,
  sortSourceHealth,
  storeIssueCount,
  storeStatusView,
} from "../views/SourcesView";

function makeHealth(source: string, overrides: Partial<SourceHealth> = {}): SourceHealth {
  return {
    adapter_id: null,
    source,
    detected: false,
    accent_color: null,
    sessions: 0,
    with_tokens: 0,
    with_title: 0,
    with_parent: 0,
    parent_resolved: 0,
    with_context: 0,
    live: 0,
    duration_ms: 0.1,
    detail: null,
    locations: [],
    stores: [],
    ...overrides,
  };
}

describe("SourcesView: ordering, warning grouping, ratios, focus jumps, and single price trigger", () => {
  it("places used sources above detected-empty and not-found sources", () => {
    const input: SourceHealth[] = [
      makeHealth("Hermes", { detected: true, sessions: 50 }),
      makeHealth("OpenCode", { detected: false, sessions: 0 }),
      makeHealth("Cursor", { detected: true, sessions: 0 }),
      makeHealth("Gemini CLI", { detected: false, sessions: 0 }),
      makeHealth("Antigravity", { detected: true, sessions: 132, live: 1 }),
      makeHealth("Grok", { detected: true, sessions: 50 }),
    ];

    const sorted = sortSourceHealth(input).map((h) => h.source);
    expect(sorted).toEqual([
      "Antigravity",
      "Hermes",
      "Grok",
      "Cursor",
      "OpenCode",
      "Gemini CLI",
    ]);
  });

  it("groups ONLY exact Grok missing-usage prefix while keeping order, exact total count, and altered/unknown warnings ungrouped", () => {
    const raw = [
      `${GROK_MISSING_USAGE_PREFIX} ~/.grok/a.jsonl`,
      "Unknown adapter warning on custom path",
      `${GROK_MISSING_USAGE_PREFIX} ~/.grok/b.jsonl`,
      `${GROK_MISSING_USAGE_PREFIX} ~/.grok/c.jsonl`,
      "Grok token totals slightly altered wording: ~/.grok/d.jsonl",
      `${GROK_MISSING_USAGE_PREFIX} ~/.grok/e.jsonl`,
      `${GROK_MISSING_USAGE_PREFIX} ~/.grok/f.jsonl`,
    ];

    const grouped = groupWarnings(raw);
    expect(grouped).toHaveLength(3);
    expect(grouped[0].kind).toBe("group");
    if (grouped[0].kind === "group") {
      expect(grouped[0].title).toBe("Grok · 5 warnings about missing usage");
      // Original relative order inside the group preserved
      expect(grouped[0].items).toEqual([raw[0], raw[2], raw[3], raw[5], raw[6]]);
    }
    expect(grouped[1]).toEqual({ kind: "single", id: "warn-1", message: raw[1] });
    expect(grouped[2]).toEqual({ kind: "single", id: "warn-4", message: raw[4] });

    // Sum of entries before and after grouping is strictly equal
    const totalAfter = grouped.reduce(
      (acc, e) => acc + (e.kind === "group" ? e.items.length : 1),
      0,
    );
    expect(totalAfter).toBe(raw.length);
  });

  it("renders F5 (4 detected / 9 not detected), handles zero denominators honestly, and focuses headings on repeated jumps", () => {
    const base = buildSyntheticPreviewPayload();
    const detected4: SourceHealth[] = [
      makeHealth("Hermes", {
        detected: true,
        sessions: 52,
        with_tokens: 52,
        with_parent: 6,
        parent_resolved: 6,
        with_context: 52,
      }),
      makeHealth("Claude Code", {
        detected: true,
        sessions: 24,
        with_tokens: 24,
        with_parent: 0, // denominator 0 -> Resolved must be "—"
        parent_resolved: 0,
      }),
      makeHealth("Codex", { detected: true, sessions: 18 }),
      makeHealth("Grok", { detected: true, sessions: 5 }),
    ];
    const undetected9: SourceHealth[] = Array.from({ length: 9 }, (_, i) =>
      makeHealth(`SyntheticAdapter${i + 1}`, { detected: false, sessions: 0, detail: "not installed" }),
    );
    const warnings = [
      ...Array.from({ length: 5 }, (_, i) => `${GROK_MISSING_USAGE_PREFIX} ~/.grok/s${i + 1}.jsonl`),
      "Custom sqlite read notice",
    ];
    const payload = {
      ...base,
      source_health: [...detected4, ...undetected9],
      warnings,
      pricing_status: { model_count: 0, age_days: null, stale: false },
    };

    const onRefreshPrices = vi.fn();
    const onCopyReport = vi.fn();

    const { rerender } = render(
      <SourcesView
        payload={payload}
        refreshingPrices={false}
        focusSection={{ section: "warnings", seq: 1 }}
        onRefreshPrices={onRefreshPrices}
        onCopyReport={onCopyReport}
      />,
    );

    // Detected table contains the 4 detected adapters; 9 undetected live in collapsible Not detected (9)
    const table = screen.getByRole("table");
    const rows = within(table).getAllByRole("row").slice(1);
    expect(rows).toHaveLength(4);
    expect(screen.getByText("Not detected (9)")).toBeInTheDocument();
    expect(screen.queryByText("SyntheticAdapter1")).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /Not detected \(9\)/ }));
    expect(screen.getByText("SyntheticAdapter1")).toBeInTheDocument();

    // Warnings header focused on jump #1; total count 6 = 5 grouped Grok + 1 unknown
    const warnHeading = screen.getByRole("heading", { name: "Collection Warnings (6)" });
    expect(document.activeElement).toBe(warnHeading);
    expect(screen.getByText("Grok · 5 warnings about missing usage")).toBeInTheDocument();
    expect(screen.getByText("Custom sqlite read notice")).toBeInTheDocument();

    // Expand grouped Grok details and verify all 5 original strings in order
    fireEvent.click(screen.getByRole("button", { name: /Grok · 5 warnings about missing usage/ }));
    expect(screen.getByText(`${GROK_MISSING_USAGE_PREFIX} ~/.grok/s1.jsonl`)).toBeInTheDocument();
    expect(screen.getByText(`${GROK_MISSING_USAGE_PREFIX} ~/.grok/s5.jsonl`)).toBeInTheDocument();

    // Neutral missing catalog copy
    expect(screen.getByText("Estimates off")).toBeInTheDocument();
    expect(
      screen.getByText("Recorded costs are unaffected. Some context limits may be unavailable."),
    ).toBeInTheDocument();

    // Second jump -> pricing heading receives focus
    rerender(
      <SourcesView
        payload={payload}
        refreshingPrices={false}
        focusSection={{ section: "pricing", seq: 2 }}
        onRefreshPrices={onRefreshPrices}
        onCopyReport={onCopyReport}
      />,
    );
    expect(document.activeElement).toBe(
      screen.getByRole("heading", { name: "OpenRouter Price Catalog" }),
    );

    // Refresh Prices triggers callback ONLY on explicit button click and disables while refreshing
    expect(onRefreshPrices).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Refresh Prices" }));
    expect(onRefreshPrices).toHaveBeenCalledTimes(1);

    rerender(
      <SourcesView
        payload={payload}
        refreshingPrices={true}
        focusSection={{ section: "pricing", seq: 2 }}
        onRefreshPrices={onRefreshPrices}
        onCopyReport={onCopyReport}
      />,
    );
    expect(screen.getByRole("button", { name: "Refreshing…" })).toBeDisabled();

    // Copy report delegates directly to payload.doctor_text callback
    fireEvent.click(screen.getByRole("button", { name: "Copy Diagnostics Report" }));
    expect(onCopyReport).toHaveBeenCalledTimes(1);
  });
});

// ---------------------------------------------------------------------------------------------
// Search locations and store status per adapter. All data below is SYNTHETIC.
// ---------------------------------------------------------------------------------------------

function loc(overrides: Partial<LocationReport> = {}): LocationReport {
  return {
    path: { kind: "home", rel: ".synthetic-agent" },
    origin: { kind: "default" },
    role: "agent_root",
    status: { kind: "exists" },
    ...overrides,
  };
}

function storeRep(overrides: Partial<StoreReport> = {}): StoreReport {
  return {
    path: { kind: "home", rel: ".synthetic-agent/state.db" },
    origin: { kind: "default" },
    status: { kind: "recognized", format: "synthetic v1" },
    note: null,
    ...overrides,
  };
}

function renderSources(source_health: SourceHealth[]) {
  // No custom-location data (the custom-location tests below pass their own).
  const payload = {
    ...buildSyntheticPreviewPayload(),
    source_health,
    warnings: [],
    custom_locations: undefined,
  };
  return render(
    <SourcesView
      payload={payload}
      refreshingPrices={false}
      onRefreshPrices={vi.fn()}
      onCopyReport={vi.fn()}
    />,
  );
}

function toggleFor(source: string): HTMLElement {
  return screen.getByRole("button", {
    name: new RegExp(`^Locations \\(\\d+\\) · Stores .* for ${source}$`),
  });
}

/**
 * The element showing a path. The text is split into a head and a
 * tail for the middle ellipsis, so it is found by its tooltip; its whole text is still the path.
 */
function pathIn(container: HTMLElement, text: string): HTMLElement {
  const el = within(container).getByTitle(text);
  expect(el.textContent).toBe(text);
  return el;
}

describe("SourcesView: search locations and store status", () => {
  it("formats paths, origins and status labels", () => {
    expect(formatPathRef({ kind: "home", rel: ".codex/sessions" })).toBe("~/.codex/sessions");
    expect(formatPathRef({ kind: "home", rel: "" })).toBe("~");
    expect(formatPathRef({ kind: "external", path: "/synthetic/codex-home" })).toBe(
      "/synthetic/codex-home",
    );
    expect(originLabel({ kind: "default" })).toBe("Default");
    expect(originLabel({ kind: "platform_default" })).toBe("Platform");
    expect(originLabel({ kind: "env", name: "CODEX_HOME" })).toBe("Env CODEX_HOME");
    expect(originLabel({ kind: "custom" })).toBe("Custom");

    expect(locationStatusView({ kind: "exists" })).toMatchObject({ label: "Exists", tone: "ok" });
    expect(locationStatusView({ kind: "missing" })).toMatchObject({ label: "Missing" });
    expect(locationStatusView({ kind: "rejected", reason: "network path" })).toEqual({
      tone: "error",
      label: "Rejected",
      detail: "network path",
    });
    expect(storeStatusView({ kind: "recognized", format: "f1" })).toMatchObject({
      label: "Recognized",
      detail: "f1",
    });
    expect(storeStatusView({ kind: "recognized_empty", format: "f1" })).toMatchObject({
      label: "Empty",
    });
    expect(storeStatusView({ kind: "unknown_format", expected: "v5" })).toEqual({
      tone: "warn",
      label: "Unknown format",
      detail: "expected v5",
    });
    expect(storeStatusView({ kind: "unreadable", detail: "locked" })).toMatchObject({
      label: "Unreadable",
      detail: "locked",
    });
    expect(storeStatusView({ kind: "rejected", reason: "symlink" })).toMatchObject({
      label: "Rejected",
      detail: "symlink",
    });
  });

  it("starts collapsed and shows locations with origin and status after expanding (detected adapter)", () => {
    renderSources([
      makeHealth("Codex", {
        detected: true,
        sessions: 3,
        locations: [
          loc({ path: { kind: "home", rel: ".codex" } }),
          loc({
            path: { kind: "external", path: "/synthetic/codex-home" },
            origin: { kind: "env", name: "CODEX_HOME" },
          }),
          loc({
            path: { kind: "home", rel: ".codex/archive" },
            origin: { kind: "platform_default" },
            role: "data_root",
            status: { kind: "missing" },
          }),
          loc({
            path: { kind: "external", path: "/synthetic/custom-root" },
            origin: { kind: "custom" },
            status: { kind: "rejected", reason: "network path is not scanned" },
          }),
        ],
      }),
    ]);

    const toggle = toggleFor("Codex");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(toggle).toHaveTextContent("Locations (4) · Stores (0)");
    expect(screen.queryByRole("group", { name: /Codex search locations/ })).not.toBeInTheDocument();

    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    const panel = screen.getByRole("group", { name: "Codex search locations and stores" });
    expect(toggle).toHaveAttribute("aria-controls", panel.id);
    expect(
      within(panel).getByRole("heading", { name: "Search locations (4)" }),
    ).toBeInTheDocument();

    expect(pathIn(panel, "~/.codex")).toBeInTheDocument();
    expect(pathIn(panel, "/synthetic/codex-home")).toBeInTheDocument();
    expect(pathIn(panel, "~/.codex/archive")).toBeInTheDocument();
    expect(within(panel).getByText("Default")).toBeInTheDocument();
    expect(within(panel).getByText("Env CODEX_HOME")).toBeInTheDocument();
    expect(within(panel).getByText("Platform")).toBeInTheDocument();
    expect(within(panel).getByText("Custom")).toBeInTheDocument();
    expect(within(panel).getAllByText("Exists")).toHaveLength(2);
    expect(within(panel).getByText("Missing")).toBeInTheDocument();
    expect(within(panel).getByText("Rejected")).toBeInTheDocument();
    expect(within(panel).getByText("network path is not scanned")).toBeInTheDocument();
    // The same role label as in the custom-location list
    expect(within(panel).getByText("Data folder")).toBeInTheDocument();
    expect(within(panel).queryByText("data root")).toBeNull();

    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(screen.queryByRole("group", { name: /Codex search locations/ })).not.toBeInTheDocument();
  });

  it("renders every store status with format, expectation, detail, reason and note", () => {
    const statuses: StoreStatus[] = [
      { kind: "recognized", format: "SQLite sessions v7" },
      { kind: "recognized_empty", format: "JSONL rollouts" },
      { kind: "unknown_format", expected: "state_5.sqlite" },
      { kind: "unreadable", detail: "database is locked" },
      { kind: "rejected", reason: "symlink below the location root" },
    ];
    renderSources([
      makeHealth("OpenCode", {
        detected: true,
        sessions: 1,
        stores: statuses.map((status, i) =>
          storeRep({
            path: { kind: "home", rel: `.opencode/store-${i}` },
            origin: i === 1 ? { kind: "env", name: "OPENCODE_DATA" } : { kind: "default" },
            status,
            note: i === 0 ? "stale pre-migration copy" : null,
          }),
        ),
      }),
    ]);

    fireEvent.click(toggleFor("OpenCode"));
    const panel = screen.getByRole("group", { name: "OpenCode search locations and stores" });
    expect(within(panel).getByRole("heading", { name: "Stores found (5)" })).toBeInTheDocument();
    expect(within(panel).getByText("Recognized")).toBeInTheDocument();
    expect(within(panel).getByText("SQLite sessions v7")).toBeInTheDocument();
    expect(within(panel).getByText("Empty")).toBeInTheDocument();
    expect(within(panel).getByText("JSONL rollouts · no sessions")).toBeInTheDocument();
    expect(within(panel).getByText("Unknown format")).toBeInTheDocument();
    expect(within(panel).getByText("expected state_5.sqlite")).toBeInTheDocument();
    expect(within(panel).getByText("Unreadable")).toBeInTheDocument();
    expect(within(panel).getByText("database is locked")).toBeInTheDocument();
    expect(within(panel).getByText("Rejected")).toBeInTheDocument();
    expect(within(panel).getByText("symlink below the location root")).toBeInTheDocument();
    expect(within(panel).getByText("Note: stale pre-migration copy")).toBeInTheDocument();
    expect(within(panel).getByText("Env OPENCODE_DATA")).toBeInTheDocument();
    expect(
      within(panel).getByText("No search locations reported for this adapter."),
    ).toBeInTheDocument();
  });

  it("shows empty-list messages when an adapter has neither locations nor stores", () => {
    renderSources([makeHealth("Hermes", { detected: true, sessions: 1 })]);
    const toggle = toggleFor("Hermes");
    expect(toggle).toHaveTextContent("Locations (0) · Stores (0)");
    fireEvent.click(toggle);
    const panel = screen.getByRole("group", { name: "Hermes search locations and stores" });
    expect(within(panel).getByText("Search locations (0)")).toBeInTheDocument();
    expect(within(panel).getByText("Stores found (0)")).toBeInTheDocument();
    expect(
      within(panel).getByText("No search locations reported for this adapter."),
    ).toBeInTheDocument();
    // Zero search locations: no claim about "searched locations" (would contradict the left column)
    expect(within(panel).getByText("No stores found.")).toBeInTheDocument();
    expect(within(panel).queryByText(/searched locations/)).not.toBeInTheDocument();
    expect(within(panel).queryByRole("list")).not.toBeInTheDocument();
  });

  it("explains an empty store list only when locations were searched", () => {
    renderSources([makeHealth("Hermes", { detected: true, sessions: 1, locations: [loc()] })]);
    fireEvent.click(toggleFor("Hermes"));
    const panel = screen.getByRole("group", { name: "Hermes search locations and stores" });
    expect(
      within(panel).getByText("No stores found at the searched locations."),
    ).toBeInTheDocument();
    expect(
      within(panel).queryByText("No search locations reported for this adapter."),
    ).not.toBeInTheDocument();
  });

  it("shows where a NOT detected adapter was searched, inside the collapsed Not detected section", () => {
    renderSources([
      makeHealth("Hermes", { detected: true, sessions: 2 }),
      makeHealth("Cursor", {
        detected: false,
        locations: [
          loc({
            path: { kind: "home", rel: ".config/Cursor/User" },
            origin: { kind: "platform_default" },
            role: "editor_user_root",
            status: { kind: "missing" },
          }),
        ],
      }),
    ]);

    // Not visible until "Not detected" is opened
    expect(screen.queryByRole("button", { name: /for Cursor$/ })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Not detected \(1\)/ }));

    const toggle = toggleFor("Cursor");
    fireEvent.click(toggle);
    const panel = screen.getByRole("group", { name: "Cursor search locations and stores" });
    expect(pathIn(panel, "~/.config/Cursor/User")).toBeInTheDocument();
    expect(within(panel).getByText("Platform")).toBeInTheDocument();
    expect(within(panel).getByText("Missing")).toBeInTheDocument();
    expect(within(panel).getByText("Editor user folder")).toBeInTheDocument();
    // The detected adapter's panel is independent and still closed
    expect(toggleFor("Hermes")).toHaveAttribute("aria-expanded", "false");
  });

  it("keeps expanded state per adapter (adapter_id wins over display name)", () => {
    renderSources([
      makeHealth("Alpha", { detected: true, sessions: 2, adapter_id: "alpha", locations: [loc()] }),
      makeHealth("Beta", { detected: true, sessions: 1, adapter_id: "beta", locations: [loc()] }),
    ]);
    fireEvent.click(toggleFor("Beta"));
    expect(toggleFor("Alpha")).toHaveAttribute("aria-expanded", "false");
    expect(toggleFor("Beta")).toHaveAttribute("aria-expanded", "true");
    expect(screen.getAllByRole("group")).toHaveLength(1);
  });

  describe("path truncation (jsdom has no layout: widths are stubbed per element)", () => {
    // A path counts as truncated when its text is longer than 40 characters.
    const widths = (el: HTMLElement) => ({
      scroll: (el.textContent ?? "").length > 40 ? 500 : 100,
      client: 100,
    });
    const originalScroll = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollWidth");
    const originalClient = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "clientWidth");
    let observers: Array<() => void> = [];

    beforeEach(() => {
      observers = [];
      Object.defineProperty(HTMLElement.prototype, "scrollWidth", {
        configurable: true,
        get(this: HTMLElement) {
          return widths(this).scroll;
        },
      });
      Object.defineProperty(HTMLElement.prototype, "clientWidth", {
        configurable: true,
        get(this: HTMLElement) {
          return widths(this).client;
        },
      });
      class FakeResizeObserver {
        constructor(private cb: () => void) {
          observers.push(() => this.cb());
        }
        observe() {}
        unobserve() {}
        disconnect() {}
      }
      vi.stubGlobal("ResizeObserver", FakeResizeObserver);
    });

    afterEach(() => {
      vi.unstubAllGlobals();
      // Restore (or drop) the stubs so other tests keep jsdom's defaults
      if (originalScroll) Object.defineProperty(HTMLElement.prototype, "scrollWidth", originalScroll);
      else Reflect.deleteProperty(HTMLElement.prototype, "scrollWidth");
      if (originalClient) Object.defineProperty(HTMLElement.prototype, "clientWidth", originalClient);
      else Reflect.deleteProperty(HTMLElement.prototype, "clientWidth");
    });

    it("truncates long paths with an ellipsis, keeps the full path as tooltip, and expands on focus", () => {
      const longRel = `${".synthetic/".repeat(12)}state.db`;
      const longExternal = `/synthetic/${"very-long-directory-name/".repeat(8)}store`;
      renderSources([
        makeHealth("Gemini CLI", {
          detected: true,
          sessions: 1,
          locations: [loc({ path: { kind: "home", rel: longRel } })],
          stores: [storeRep({ path: { kind: "external", path: longExternal } })],
        }),
      ]);
      fireEvent.click(toggleFor("Gemini CLI"));

      // Middle ellipsis, the distinguishing last component stays visible.
      const homePath = pathIn(document.body, `~/${longRel}`);
      const head = homePath.querySelector('[data-path-part="head"]') as HTMLElement;
      const tail = homePath.querySelector('[data-path-part="tail"]') as HTMLElement;
      expect(head).toHaveClass("truncate");
      expect(head).toHaveClass("min-w-0");
      expect(tail.textContent).toBe("/state.db");
      expect(tail).toHaveClass("shrink-0");
      // A max-width below 100 % clips short tails (the inner box is content-sized; found in
      // a DOM measurement with `~/.gemini`).
      expect(tail).toHaveClass("max-w-full");
      expect(homePath).toHaveAttribute("data-truncated", "true");
      // The path itself is no tab stop any more; the button below is.
      expect(homePath).not.toHaveAttribute("tabindex");

      const extPath = pathIn(document.body, longExternal);
      expect(extPath).toHaveAttribute("data-truncated", "true");
      expect(
        extPath.querySelector('[data-path-part="tail"]')?.textContent,
      ).toBe("/store");

      // "Show full path" is a native 24 px button next to a truncated path.
      const buttons = screen.getAllByRole("button", { name: "Show full path" });
      expect(buttons).toHaveLength(2);
      const show = buttons[0];
      expect(show).toHaveAttribute("aria-expanded", "false");
      expect(show).toHaveAttribute("aria-describedby", homePath.id);
      expect(show.className).toContain("min-h-[24px]");
      expect(show.className).toContain("min-w-[24px]");
      expect(show.className).not.toContain("outline-none");
      show.focus();
      fireEvent.click(show);
      expect(show).toHaveAttribute("aria-expanded", "true");
      expect(show).toHaveAccessibleName("Hide full path");
      expect(document.activeElement).toBe(show);
      // Expanded: the whole path in one wrapping element, nothing shortened.
      expect(homePath).toHaveAttribute("data-expanded", "true");
      expect(homePath.querySelector('[data-path-part="head"]')).toBeNull();
      const full = homePath.firstElementChild as HTMLElement;
      expect(full.textContent).toBe(`~/${longRel}`);
      expect(full).toHaveClass("whitespace-normal");
      expect(full.className).toContain("[overflow-wrap:anywhere]");
      fireEvent.click(show);
      expect(show).toHaveAttribute("aria-expanded", "false");
      expect(homePath.querySelector('[data-path-part="head"]')).not.toBeNull();
    });

    it("offers Show full path only for truncated paths; every path keeps its tooltip", () => {
      renderSources([
        makeHealth("Gemini CLI", {
          detected: true,
          sessions: 1,
          locations: [
            loc({ path: { kind: "home", rel: ".gemini" } }),
            loc({ path: { kind: "external", path: `/synthetic/${"deep/".repeat(20)}root` } }),
          ],
        }),
      ]);
      fireEvent.click(toggleFor("Gemini CLI"));
      const short = pathIn(document.body, "~/.gemini");
      expect(short).toHaveAttribute("data-truncated", "false");
      expect(short).not.toHaveAttribute("tabindex");
      const long = pathIn(document.body, `/synthetic/${"deep/".repeat(20)}root`);
      expect(long).toHaveAttribute("data-truncated", "true");
      const buttons = screen.getAllByRole("button", { name: "Show full path" });
      expect(buttons).toHaveLength(1);
      expect(buttons[0]).toHaveAttribute("aria-describedby", long.id);
    });

    it("re-measures on resize but keeps the button while the path is expanded", () => {
      const longPath = `/synthetic/${"deep/".repeat(20)}root`;
      let wide = false;
      Object.defineProperty(HTMLElement.prototype, "clientWidth", {
        configurable: true,
        get(this: HTMLElement) {
          return wide ? 1000 : 100;
        },
      });
      renderSources([
        makeHealth("Gemini CLI", {
          detected: true,
          sessions: 1,
          locations: [loc({ path: { kind: "external", path: longPath } })],
        }),
      ]);
      fireEvent.click(toggleFor("Gemini CLI"));
      const show = () => screen.queryByRole("button", { name: /full path/ });
      expect(show()).not.toBeNull();

      // Container grows: the path fits, the button goes away
      wide = true;
      act(() => observers.forEach((cb) => cb()));
      expect(show()).toBeNull();

      // Container shrinks again: the button returns
      wide = false;
      act(() => observers.forEach((cb) => cb()));
      expect(show()).not.toBeNull();

      // While expanded a resize must not remove the button (it may hold the focus)
      const button = show() as HTMLElement;
      button.focus();
      fireEvent.click(button);
      wide = true;
      act(() => observers.forEach((cb) => cb()));
      expect(show()).toBe(button);
      expect(document.activeElement).toBe(button);

      // Collapsing re-measures: it fits now, so no button
      fireEvent.click(button);
      expect(show()).toBeNull();
    });
  });

  it("shows a store-issue hint on the collapsed toggle, in the accessible name, only for warn/error stores", () => {
    renderSources([
      makeHealth("Codex", {
        detected: true,
        sessions: 1,
        stores: [
          storeRep({ status: { kind: "recognized", format: "f" } }),
          storeRep({ status: { kind: "recognized_empty", format: "f" } }),
          storeRep({ status: { kind: "unknown_format", expected: "v5" } }),
        ],
      }),
      makeHealth("OpenCode", {
        detected: true,
        sessions: 1,
        stores: [
          storeRep({ status: { kind: "unreadable", detail: "locked" } }),
          storeRep({ status: { kind: "rejected", reason: "symlink" } }),
        ],
      }),
      makeHealth("Claude Code", {
        detected: true,
        sessions: 1,
        stores: [storeRep({ status: { kind: "recognized", format: "f" } })],
        // A rejected search location counts as an issue as well
        locations: [loc({ status: { kind: "rejected", reason: "network path" } })],
      }),
      makeHealth("Hermes", {
        detected: true,
        sessions: 1,
        stores: [storeRep({ status: { kind: "recognized", format: "f" } })],
        locations: [loc({ status: { kind: "missing" } })],
      }),
    ]);
    const codex = toggleFor("Codex");
    expect(codex).toHaveClass("whitespace-nowrap"); // issue hint must not wrap the 24 px target
    expect(codex).toHaveTextContent(/·\s*1 issue/);
    expect(codex).toHaveAccessibleName("Locations (0) · Stores (3) · 1 issue for Codex");
    const warnIcon = codex.querySelector("svg.text-\\[var\\(--state-warn\\)\\]");
    expect(warnIcon).not.toBeNull();
    expect(warnIcon).toHaveAttribute("aria-hidden", "true");

    const opencode = toggleFor("OpenCode");
    expect(opencode).toHaveTextContent(/·\s*2 issues/);
    expect(opencode).toHaveAccessibleName("Locations (0) · Stores (2) · 2 issues for OpenCode");

    const claude = toggleFor("Claude Code");
    expect(claude).toHaveAccessibleName("Locations (1) · Stores (1) · 1 issue for Claude Code");
    expect(claude.querySelector("svg.text-\\[var\\(--state-warn\\)\\]")).not.toBeNull();

    // Ok stores and a missing (not rejected) location are no issue
    const hermes = toggleFor("Hermes");
    expect(hermes).not.toHaveTextContent(/issue/);
    expect(hermes.querySelector("svg.text-\\[var\\(--state-warn\\)\\]")).toBeNull();

    // The hint stays while collapsed and after expanding
    fireEvent.click(codex);
    expect(codex).toHaveTextContent(/·\s*1 issue/);
  });

  it("counts only warn and error stores", () => {
    expect(storeIssueCount([])).toBe(0);
    expect(
      storeIssueCount([
        storeRep({ status: { kind: "recognized", format: "f" } }),
        storeRep({ status: { kind: "recognized_empty", format: "f" } }),
      ]),
    ).toBe(0);
    expect(
      storeIssueCount([
        storeRep({ status: { kind: "unknown_format", expected: "v" } }),
        storeRep({ status: { kind: "unreadable", detail: "d" } }),
        storeRep({ status: { kind: "rejected", reason: "r" } }),
      ]),
    ).toBe(3);
  });

  it("keeps the sr-only suffix inside a positioned toggle and the scroll container positioned (no document overflow)", () => {
    const { container } = renderSources([
      makeHealth("Codex", { detected: true, sessions: 1, locations: [loc()] }),
      makeHealth("Cursor", { detected: false, locations: [loc()] }),
    ]);
    fireEvent.click(screen.getByRole("button", { name: /Not detected \(1\)/ }));
    // absolute `sr-only` spans need a positioned ancestor inside the scroll container, otherwise
    // they sit in the initial containing block and let the document scroll past the viewport
    const scroller = container.firstElementChild as HTMLElement;
    expect(scroller).toHaveClass("overflow-y-auto");
    expect(scroller).toHaveClass("relative");
    for (const source of ["Codex", "Cursor"]) {
      const toggle = toggleFor(source);
      expect(toggle).toHaveClass("relative");
      const suffix = toggle.querySelector(".sr-only");
      expect(suffix).not.toBeNull();
      expect(suffix?.textContent).toBe(` for ${source}`);
    }
  });

  it("places the toggle of a detected adapter on its own row and indents the panel row like the other sections", () => {
    renderSources([
      makeHealth("Codex", {
        detected: true,
        sessions: 1,
        detail: "~/.codex (synthetic)",
        locations: [loc()],
      }),
    ]);
    const toggle = toggleFor("Codex");
    // own row below the path detail, not in the name/Details row; `mt-1.5` leaves room for the
    // 2 px focus ring + 2 px offset above the toggle
    expect(toggle.parentElement).toHaveClass("mt-1.5");
    expect(toggle.parentElement?.previousElementSibling).toHaveTextContent("~/.codex (synthetic)");
    fireEvent.click(toggle);
    const cell = screen.getByRole("group", { name: "Codex search locations and stores" })
      .parentElement;
    expect(cell?.tagName).toBe("TD");
    expect(cell).toHaveClass("px-4");
  });

  it("operates by keyboard: native focusable button keeps focus while toggling, with a 24 px target", () => {
    renderSources([makeHealth("Aider", { detected: true, sessions: 1, locations: [loc()] })]);
    const toggle = toggleFor("Aider");
    expect(toggle.tagName).toBe("BUTTON");
    expect(toggle).not.toHaveAttribute("tabindex", "-1");
    expect(toggle.className).toContain("min-h-[24px]");
    expect(toggle.className).not.toContain("outline-none");

    toggle.focus();
    expect(document.activeElement).toBe(toggle);
    // Enter/Space on a native <button> dispatch click; jsdom does not synthesize it from keydown.
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(document.activeElement).toBe(toggle);
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(document.activeElement).toBe(toggle);
  });

  it("relies on the global 2px focus ring for buttons and focusable path text", () => {
    const css = readFileSync(join(process.cwd(), "src", "index.css"), "utf8");
    expect(css).toMatch(
      /:where\(button, a, input, select, textarea, \[tabindex\]\):focus-visible\s*\{[^}]*outline:\s*2px solid var\(--focus-ring\)/,
    );
  });

  it("does not turn status into a color-only signal (icon is decorative, text carries the status)", () => {
    renderSources([
      makeHealth("Codex", {
        detected: true,
        sessions: 1,
        locations: [loc({ status: { kind: "rejected", reason: "network path" } })],
      }),
    ]);
    fireEvent.click(toggleFor("Codex"));
    const label = screen.getByText("Rejected");
    expect(label.parentElement?.querySelector("svg")).toHaveAttribute("aria-hidden", "true");
    expect(label.parentElement?.className).toContain("var(--state-error)");
  });

  it("synthetic preview covers every location and store status, Env CODEX_HOME external, and unknown_format", () => {
    const p = buildSyntheticPreviewPayload();
    const locs = p.source_health.flatMap((h) => h.locations);
    const stores = p.source_health.flatMap((h) => h.stores);
    const locKinds: LocationStatus["kind"][] = ["exists", "missing", "rejected"];
    locKinds.forEach((k) => expect(locs.some((l) => l.status.kind === k)).toBe(true));
    (
      ["recognized", "recognized_empty", "unknown_format", "unreadable", "rejected"] as const
    ).forEach((k) => expect(stores.some((s) => s.status.kind === k)).toBe(true));
    expect(
      locs.some(
        (l) =>
          l.path.kind === "external" && l.origin.kind === "env" && l.origin.name === "CODEX_HOME",
      ),
    ).toBe(true);
    expect([...locs, ...stores].some((e) => e.origin.kind === "platform_default")).toBe(true);
    expect([...locs, ...stores].some((e) => e.origin.kind === "custom")).toBe(true);
    // Undetected adapters expose where they searched; at least one has an empty list
    const undetected = p.source_health.filter((h) => !h.detected);
    expect(undetected.some((h) => h.locations.length > 0)).toBe(true);
    expect(p.source_health.some((h) => h.locations.length === 0)).toBe(true);
    // No contradictory empty texts: every adapter with sessions lists at least one store
    p.source_health
      .filter((h) => h.sessions > 0)
      .forEach((h) => expect(h.stores.length, h.source).toBeGreaterThan(0));
    // A long path (tooltip case), a note and store issues are present
    const allPaths = [...locs, ...stores].map((e) => formatPathRef(e.path));
    expect(allPaths.some((t) => t.length > 100)).toBe(true);
    expect(stores.some((s) => s.note !== null)).toBe(true);
    expect(p.source_health.some((h) => storeIssueCount(h.stores) === 1)).toBe(true);
    expect(p.source_health.some((h) => storeIssueCount(h.stores) >= 2)).toBe(true);
    // Synthetic only: no real-looking user paths
    const json = JSON.stringify([locs, stores]);
    expect(json).not.toMatch(/\/home\/|\/Users\/|C:\\Users/);
  });

  it("renders the synthetic preview Sources view with locations for detected and undetected adapters", () => {
    const payload = buildSyntheticPreviewPayload();
    render(
      <SourcesView
        payload={payload}
        refreshingPrices={false}
        onRefreshPrices={vi.fn()}
        onCopyReport={vi.fn()}
      />,
    );
    fireEvent.click(toggleFor("Codex"));
    const panel = screen.getByRole("group", { name: "Codex search locations and stores" });
    expect(within(panel).getAllByText("Env CODEX_HOME")).toHaveLength(2); // location + store
    expect(within(panel).getByText("/synthetic/codex-home")).toBeInTheDocument();
    expect(within(panel).getByText("Unknown format")).toBeInTheDocument();
    expect(within(panel).getByText("expected state_5.sqlite (synthetic)")).toBeInTheDocument();
  });
});
