// Source issues in the status bar and the Sources view (role labels, path rows, memory-mode
// texts), and the SYNTHETIC review scenario of the browser preview. All data is SYNTHETIC.
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { StatusBar } from "../components/StatusBar";
import {
  CUSTOM_ROLES,
  SYNTHETIC_MEMORY_NOTICE,
  SYNTHETIC_PREVIEW_ADD_REJECTION,
  SYNTHETIC_PREVIEW_DIALOG_MS,
  buildSyntheticPreviewPayload,
  syntheticPreviewAdd,
  syntheticPreviewScenario,
} from "../lib/syntheticPreview";
import type {
  CustomLocationAdapter,
  CustomLocationsInfo,
  LocationReport,
  LocationRole,
  SourceHealth,
  ViewPayload,
} from "../lib/types";
import {
  SourcesView,
  customRoleText,
  locationIssueCount,
  locationStatusView,
  roleLabel,
  sourceIssueCount,
  totalSourceIssues,
} from "../views/SourcesView";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

import App from "../App";

function health(source: string, adapter_id: string, overrides: Partial<SourceHealth> = {}) {
  return {
    adapter_id,
    source,
    detected: true,
    accent_color: null,
    sessions: 1,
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
  } satisfies SourceHealth;
}

function location(overrides: Partial<LocationReport>): LocationReport {
  return {
    path: { kind: "external", path: "/synthetic/loc" },
    origin: { kind: "default" },
    role: "data_root",
    status: { kind: "exists" },
    ...overrides,
  };
}

function info(adapters: CustomLocationAdapter[], overrides: Partial<CustomLocationsInfo> = {}) {
  return {
    persistent: true,
    max_per_adapter: 8,
    adapters,
    notice: null,
    ...overrides,
  } satisfies CustomLocationsInfo;
}

function renderSources(
  source_health: SourceHealth[],
  custom: CustomLocationsInfo,
  extra: Partial<ViewPayload> = {},
) {
  const payload: ViewPayload = {
    ...buildSyntheticPreviewPayload(),
    source_health,
    warnings: [],
    environment_notes: [],
    custom_locations: custom,
    ...extra,
  };
  return render(
    <SourcesView
      payload={payload}
      refreshingPrices={false}
      onRefreshPrices={vi.fn()}
      onCopyReport={vi.fn()}
      onAddLocation={vi.fn()}
      onRemoveLocation={vi.fn()}
    />,
  );
}

function openPanel(source: string): HTMLElement {
  fireEvent.click(screen.getByRole("button", { name: new RegExp(`for ${source}$`) }));
  return screen.getByRole("group", { name: `${source} search locations and stores` });
}

function statusBar(warningCount: number, sourceIssueCount: number) {
  const onOpenWarnings = vi.fn();
  const onOpenSourceIssues = vi.fn();
  render(
    <StatusBar
      collectedAt={1_780_000_000}
      nowSec={1_780_000_001}
      durationMs={1}
      livePaused={false}
      pricingStatus={{ model_count: 1, age_days: 0, stale: false }}
      warningCount={warningCount}
      sourceIssueCount={sourceIssueCount}
      syntheticMode={false}
      onOpenPricing={vi.fn()}
      onOpenWarnings={onOpenWarnings}
      onOpenSourceIssues={onOpenSourceIssues}
    />,
  );
  return { onOpenWarnings, onOpenSourceIssues };
}

describe("status bar never shows a bare '0 warnings' next to source issues", () => {
  it("0 warnings + issues: shows only the source issues, as a link into Sources", () => {
    const { onOpenSourceIssues } = statusBar(0, 3);
    expect(screen.queryByRole("button", { name: /warnings?$/ })).toBeNull();
    expect(screen.queryByText(/0 warnings/)).toBeNull();
    const issues = screen.getByRole("button", { name: "3 source issues" });
    expect(issues.className).toContain("var(--state-warn)");
    expect(issues.className).toContain("min-h-[24px]");
    fireEvent.click(issues);
    expect(onOpenSourceIssues).toHaveBeenCalledTimes(1);
  });

  it("warnings + issues: shows both, short; singular forms", () => {
    const { onOpenWarnings, onOpenSourceIssues } = statusBar(1, 1);
    fireEvent.click(screen.getByRole("button", { name: "1 warning" }));
    fireEvent.click(screen.getByRole("button", { name: "1 source issue" }));
    expect(onOpenWarnings).toHaveBeenCalledTimes(1);
    expect(onOpenSourceIssues).toHaveBeenCalledTimes(1);
    expect(screen.getByTestId("statusbar-problems")).toHaveTextContent("1 warning·1 source issue");
  });

  it("nothing to report: keeps the calm '0 warnings'", () => {
    statusBar(0, 0);
    expect(screen.getByRole("button", { name: "0 warnings" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /source issue/ })).toBeNull();
  });

  it("uses the same count as the toggle hints and the warnings-card hint", () => {
    const sources = [
      health("OpenCode", "opencode", {
        locations: [
          location({ origin: { kind: "custom" }, status: { kind: "rejected", reason: "r" } }),
          location({ origin: { kind: "custom" }, status: { kind: "missing" } }),
          location({ origin: { kind: "default" }, status: { kind: "missing" } }),
        ],
      }),
      health("Codex", "codex", {
        stores: [
          {
            path: { kind: "home", rel: ".codex/x" },
            origin: { kind: "default" },
            status: { kind: "unreadable", detail: "d" },
            note: null,
          },
        ],
      }),
    ];
    expect(totalSourceIssues(sources)).toBe(3);
    renderSources(sources, info([]));
    expect(screen.getByTestId("source-issues-hint")).toHaveTextContent(
      "3 locations or stores need attention",
    );
    const toggleText = screen
      .getAllByRole("button", { name: /^Locations \(/ })
      .map((b) => b.textContent ?? "");
    expect(toggleText.some((t) => t.includes("2 issues"))).toBe(true);
    expect(toggleText.some((t) => t.includes("1 issue"))).toBe(true);
  });

  it("the warnings card points to source issues also when there are warnings", () => {
    renderSources(
      [
        health("OpenCode", "opencode", {
          locations: [location({ origin: { kind: "custom" }, status: { kind: "missing" } })],
        }),
      ],
      info([]),
      { warnings: ["SYNTHETIC warning"] },
    );
    expect(screen.getByTestId("source-issues-hint")).toHaveTextContent(
      "1 location or store needs attention",
    );
  });
});

describe("App wiring of the source issue count (SYNTHETIC preview)", () => {
  afterEach(() => {
    window.history.replaceState({}, "", "/");
  });

  it("default preview: warnings and source issues side by side, issues open Sources", () => {
    const expected = totalSourceIssues(buildSyntheticPreviewPayload().source_health);
    expect(expected).toBeGreaterThan(0);
    render(<App testContainerSize={{ width: 1480, height: 880 }} />);
    expect(screen.getByRole("button", { name: /^2 warnings$/ })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: `${expected} source issues` }));
    expect(screen.getByRole("heading", { name: /^Collection Warnings \(2\)/ })).toBeInTheDocument();
    expect(screen.getByTestId("source-issues-hint")).toHaveTextContent(
      `${expected} locations or stores need attention`,
    );
  });

  it("review scenario: 0 warnings plus a source problem never reads '0 warnings'", () => {
    window.history.replaceState({}, "", "/?preview=review");
    const expected = totalSourceIssues(buildSyntheticPreviewPayload("review").source_health);
    expect(expected).toBeGreaterThan(0);
    render(<App testContainerSize={{ width: 1480, height: 880 }} />);
    expect(screen.queryByRole("button", { name: /warnings?$/ })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: `${expected} source issues` }));
    expect(screen.getByRole("heading", { name: /^Collection Warnings \(0\)/ })).toBeInTheDocument();
    expect(screen.getByText("No warnings recorded during the latest collection pass.")).toBeTruthy();
    expect(screen.getByTestId("source-issues-hint")).toHaveTextContent(
      `${expected} locations or stores need attention`,
    );
  });
});

describe("adapters without custom-location roles", () => {
  it("says custom locations are not supported, without 'listed above', with the separator", () => {
    renderSources(
      [health("Synthetic Agent", "synthetic-agent")],
      info([{ adapter_id: "synthetic-agent", roles: [], locations: [] }]),
    );
    const panel = openPanel("Synthetic Agent");
    const text = within(panel).getByText(
      "Custom locations are not supported for Synthetic Agent. ConvoyLens reads only its default and environment-variable locations.",
    );
    expect(text.textContent).not.toContain("listed above");
    const section = text.closest("section") as HTMLElement;
    // The same separator as the branch with roles
    expect(section.className).toContain("border-t");
    expect(section.className).toContain("pt-2");
  });
});

describe("a missing custom location is an issue, a missing default is not", () => {
  it("tone and count", () => {
    expect(locationStatusView({ kind: "missing" }, { kind: "custom" }).tone).toBe("warn");
    expect(locationStatusView({ kind: "missing" }, { kind: "default" }).tone).toBe("muted");
    expect(locationStatusView({ kind: "missing" }, { kind: "platform_default" }).tone).toBe(
      "muted",
    );
    expect(locationStatusView({ kind: "missing" }, { kind: "env", name: "X" }).tone).toBe(
      "muted",
    );
    const h = health("Cline", "cline", {
      locations: [
        location({ origin: { kind: "custom" }, status: { kind: "missing" } }),
        location({ origin: { kind: "default" }, status: { kind: "missing" } }),
        location({ origin: { kind: "custom" }, status: { kind: "exists" } }),
      ],
    });
    expect(locationIssueCount(h.locations)).toBe(1);
    expect(sourceIssueCount(h)).toBe(1);
  });

  it("renders the warn tone in the search list and in the custom list, and counts it on the toggle", () => {
    const path = "/synthetic/cline-portable/data";
    renderSources(
      [
        health("Cline", "cline", {
          locations: [
            location({
              path: { kind: "external", path },
              origin: { kind: "custom" },
              status: { kind: "missing" },
            }),
            location({
              path: { kind: "home", rel: ".cline" },
              origin: { kind: "default" },
              role: "agent_root",
              status: { kind: "missing" },
            }),
          ],
        }),
      ],
      info([
        {
          adapter_id: "cline",
          roles: CUSTOM_ROLES.cline,
          locations: [{ path, display: { kind: "external", path }, role: "data_root" }],
        },
      ]),
    );
    expect(screen.getByRole("button", { name: /for Cline$/ })).toHaveTextContent("1 issue");
    const panel = openPanel("Cline");
    const missing = within(panel).getAllByText("Missing");
    expect(missing).toHaveLength(3);
    const tones = missing.map((m) => (m.parentElement as HTMLElement).className);
    expect(tones.filter((c) => c.includes("var(--state-warn)"))).toHaveLength(2);
    expect(tones.filter((c) => c.includes("var(--text-2)"))).toHaveLength(1);
  });
});

describe("role labels and path rows", () => {
  it("search locations use the same role labels as custom locations", () => {
    const roles: LocationRole[] = [
      "agent_root",
      "data_root",
      "sqlite_dir",
      "sqlite_file",
      "analytics_file",
      "editor_user_root",
    ];
    renderSources(
      [
        health("Cline", "cline", {
          locations: roles.map((role, i) =>
            location({ role, path: { kind: "external", path: `/synthetic/r${i}` } }),
          ),
        }),
      ],
      info([]),
    );
    const panel = openPanel("Cline");
    for (const role of roles) {
      expect(within(panel).getByText(roleLabel(role))).toBeInTheDocument();
      expect(roleLabel(role)).toBe(customRoleText("cline", role).label);
      expect(within(panel).queryByText(role.replace(/_/g, " "))).toBeNull();
    }
    // Room between path and button, and the same row height with or without button
    const row = panel.querySelector("[data-path-row]") as HTMLElement;
    expect(row.className).toContain("gap-2");
    expect(row.className).toContain("min-h-6");
  });
});

describe("memory mode texts", () => {
  it("the notice has one colon, is not repeated under Environment Notes, and the list says 'not saved'", () => {
    renderSources(
      [health("Gemini CLI", "gemini-cli")],
      info([{ adapter_id: "gemini-cli", roles: ["data_root"], locations: [] }], {
        persistent: false,
        notice: SYNTHETIC_MEMORY_NOTICE,
      }),
      { environment_notes: [SYNTHETIC_MEMORY_NOTICE, "SYNTHETIC other note"] },
    );
    const banner = screen.getByTestId("custom-location-notice");
    expect(banner.textContent).toBe(`Memory mode (custom location): ${SYNTHETIC_MEMORY_NOTICE}`);
    expect(SYNTHETIC_MEMORY_NOTICE).toMatch(/^The data folder overlaps a custom location of \w+\./);
    expect(SYNTHETIC_MEMORY_NOTICE).not.toMatch(/\//);
    expect(screen.getAllByText(SYNTHETIC_MEMORY_NOTICE, { exact: false })).toHaveLength(1);
    expect(screen.getByRole("heading", { name: "Environment Notes" })).toBeInTheDocument();
    expect(screen.getByText("SYNTHETIC other note")).toBeInTheDocument();
    const panel = openPanel("Gemini CLI");
    expect(within(panel).getByTestId("custom-locations-storage")).toHaveTextContent(
      "For data in a non-standard place. ConvoyLens only reads these locations; the path is not saved (memory mode) and is used in this session only.",
    );
  });

  it("without memory mode the path is kept in settings.json and notes stay as they are", () => {
    renderSources(
      [health("Gemini CLI", "gemini-cli")],
      info([{ adapter_id: "gemini-cli", roles: ["data_root"], locations: [] }]),
      { environment_notes: [SYNTHETIC_MEMORY_NOTICE] },
    );
    expect(screen.queryByTestId("custom-location-notice")).toBeNull();
    expect(screen.getByText(SYNTHETIC_MEMORY_NOTICE)).toBeInTheDocument();
    const panel = openPanel("Gemini CLI");
    const storage = within(panel).getByTestId("custom-locations-storage");
    expect(storage).toHaveTextContent("the path is kept in settings.json on this device.");
    expect(storage.className).toContain("var(--text-3)");
  });

  it("the preview's settings warning ends with how to fix it", () => {
    const settingsWarnings = buildSyntheticPreviewPayload().warnings.filter((w) =>
      w.startsWith("Settings:"),
    );
    expect(settingsWarnings.length).toBeGreaterThan(0);
    for (const w of settingsWarnings) expect(w).toMatch(/; remove it from settings\.json$/);
  });
});

describe("role texts", () => {
  it("smoothed wording", () => {
    expect(roleLabel("editor_user_root")).toBe("Editor user folder");
    expect(customRoleText("opencode", "sqlite_file").hint).toBe(
      "An OpenCode database file, like the file OPENCODE_DB points to.",
    );
    for (const [id, role] of [
      ["opencode", "data_root"],
      ["cursor", "editor_user_root"],
      ["cline", "editor_user_root"],
      ["roo-code", "editor_user_root"],
    ] as const) {
      const hint = customRoleText(id, role).hint;
      expect(hint).toContain("(e.g. on Linux ~/");
      expect(hint).not.toMatch(/\(on Linux/);
    }
    for (const [id, roles] of Object.entries(CUSTOM_ROLES)) {
      for (const role of roles) {
        const t = customRoleText(id, role);
        expect(t.label).not.toMatch(/User folder/);
        expect(t.hint).not.toMatch(/'s User folder/);
      }
    }
  });
});

describe("SYNTHETIC review scenario of the browser preview", () => {
  afterEach(() => {
    vi.useRealTimers();
    window.history.replaceState({}, "", "/");
  });

  it("is selected only by ?preview=review", () => {
    expect(syntheticPreviewScenario("")).toBe("default");
    expect(syntheticPreviewScenario("?preview=other")).toBe("default");
    expect(syntheticPreviewScenario("?preview=review")).toBe("review");
  });

  it("has no warnings, consistent stores, Hermes at the limit, and source issues left", () => {
    const p = buildSyntheticPreviewPayload("review");
    expect(p.warnings).toEqual([]);
    expect(
      p.source_health.flatMap((h) => h.stores).filter((s) => s.status.kind === "unknown_format"),
    ).toEqual([]);
    const hermes = p.custom_locations!.adapters.find((a) => a.adapter_id === "hermes")!;
    expect(hermes.locations).toHaveLength(p.custom_locations!.max_per_adapter);
    const h = p.source_health.find((x) => x.adapter_id === "hermes")!;
    for (const l of hermes.locations) {
      expect(l.path).toMatch(/^\/synthetic\//);
      expect(
        h.locations.some(
          (r) => r.origin.kind === "custom" && r.path.kind === "external" && r.path.path === l.path,
        ),
      ).toBe(true);
    }
    expect(totalSourceIssues(p.source_health)).toBeGreaterThan(0);
    // The default preview is unchanged by the scenario switch.
    expect(buildSyntheticPreviewPayload().warnings.length).toBe(2);
  });

  it("answers Add with a rejection by default and with 'added' after a synthetic wait in review", async () => {
    await expect(syntheticPreviewAdd("default")).resolves.toEqual(SYNTHETIC_PREVIEW_ADD_REJECTION);
    vi.useFakeTimers();
    let answer: unknown = null;
    void syntheticPreviewAdd("review").then((a) => (answer = a));
    await vi.advanceTimersByTimeAsync(SYNTHETIC_PREVIEW_DIALOG_MS - 1);
    expect(answer).toBeNull();
    await vi.advanceTimersByTimeAsync(1);
    expect(answer).toEqual({ status: "added" });
  });

  it("App: limit reached for Hermes; Cline offers 4 roles, waits for the dialog, then succeeds", async () => {
    window.history.replaceState({}, "", "/?preview=review");
    vi.useFakeTimers({ shouldAdvanceTime: true });
    render(<App testContainerSize={{ width: 1480, height: 880 }} />);
    fireEvent.click(screen.getByRole("button", { name: /source issues$/ }));

    const hermes = openPanel("Hermes");
    expect(within(hermes).getByRole("heading", { name: "Custom locations (8 of 8)" })).toBeTruthy();
    expect(within(hermes).getByRole("button", { name: /^Add location…/ })).toBeDisabled();
    expect(within(hermes).getByText("Limit of 8 reached.")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: /^Not detected/ }));
    const cline = openPanel("Cline");
    const add = within(cline).getByRole("button", { name: "Add location… for Cline" });
    fireEvent.click(add);
    const chooser = within(cline).getByRole("group", { name: "Location type for Cline" });
    const options = within(chooser)
      .getAllByRole("button")
      .filter((b) => b.textContent !== "Cancel");
    expect(options).toHaveLength(4);
    await act(async () => {
      fireEvent.click(options[1]);
    });
    expect(add).toHaveTextContent("Waiting for the dialog…");
    expect(add).toBeDisabled();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(SYNTHETIC_PREVIEW_DIALOG_MS);
    });
    expect(within(cline).getByRole("status")).toHaveTextContent(
      "Location added. Sources were scanned again.",
    );
    expect(add).toHaveTextContent("Add location…");
    // Focus returns to Add location… after a slow dialog, too.
    expect(document.activeElement).toBe(add);
  });
});

// An issue of a NOT detected adapter (e.g. its only location
// is a missing custom one) stays marked in the collapsed "Not detected" header.
describe("issues inside the collapsed Not detected section", () => {
  it("shows the issue count in the Not detected header and none without issues", () => {
    const missingCustom = health("Cline", "cline", {
      detected: false,
      sessions: 0,
      locations: [location({ origin: { kind: "custom" }, status: { kind: "missing" } })],
    });
    const quiet = health("Aider", "aider", {
      detected: false,
      sessions: 0,
      locations: [location({ status: { kind: "missing" } })],
    });
    const { unmount } = renderSources([missingCustom, quiet], info([]));
    const header = screen.getByRole("button", { name: /^Not detected \(2\)/ });
    expect(header).toHaveTextContent("1 issue");
    expect(header).toHaveAttribute("aria-expanded", "false");
    unmount();

    renderSources([quiet], info([]));
    expect(screen.getByRole("button", { name: /^Not detected \(1\)/ })).not.toHaveTextContent(
      /issue/,
    );
  });
});
