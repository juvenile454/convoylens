// Custom agent locations in the Sources view (add/remove, role choice, rejection, memory
// mode) and further Sources view cases that are not covered in SourcesView.test.tsx. All data is
// SYNTHETIC; no real path is used.
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  SYNTHETIC_MEMORY_NOTICE,
  SYNTHETIC_PREVIEW_ADD_REJECTION,
  buildSyntheticPreviewPayload,
} from "../lib/syntheticPreview";
import type {
  AppSettings,
  CustomLocationAdapter,
  CustomLocationsInfo,
  LocationChange,
  LocationRole,
  SourceHealth,
  ViewPayload,
} from "../lib/types";
import {
  SourcesView,
  customRoleText,
  locationIssueCount,
  sourceIssueCount,
  splitPathForEllipsis,
} from "../views/SourcesView";

const invokeMock = vi.fn();
const listenMock = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({
  invoke: (...args: unknown[]) => invokeMock(...args),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: (...args: unknown[]) => listenMock(...args),
}));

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

function info(adapters: CustomLocationAdapter[], overrides: Partial<CustomLocationsInfo> = {}) {
  return {
    persistent: true,
    max_per_adapter: 8,
    adapters,
    notice: null,
    ...overrides,
  } satisfies CustomLocationsInfo;
}

const GEMINI: CustomLocationAdapter = {
  adapter_id: "gemini-cli",
  roles: ["data_root"],
  locations: [],
};
const OPENCODE: CustomLocationAdapter = {
  adapter_id: "opencode",
  roles: ["data_root", "sqlite_file"],
  locations: [
    {
      path: "/synthetic/oc-data",
      display: { kind: "external", path: "/synthetic/oc-data" },
      role: "data_root",
    },
  ],
};
const CODEX: CustomLocationAdapter = { adapter_id: "codex", roles: [], locations: [] };

function renderView(
  source_health: SourceHealth[],
  custom: CustomLocationsInfo,
  handlers: {
    onAdd?: (a: string, r: LocationRole) => Promise<LocationChange>;
    onRemove?: (a: string, p: string) => Promise<LocationChange>;
  } = {},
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
      onAddLocation={handlers.onAdd}
      onRemoveLocation={handlers.onRemove}
    />,
  );
}

function openPanel(source: string): HTMLElement {
  fireEvent.click(screen.getByRole("button", { name: new RegExp(`for ${source}$`) }));
  return screen.getByRole("group", { name: `${source} search locations and stores` });
}

describe("custom locations in Sources", () => {
  it("adds a location with a single role: no role choice, the role is explained, success is announced", async () => {
    const onAdd = vi.fn(async () => ({ status: "added" }) as LocationChange);
    renderView([health("Gemini CLI", "gemini-cli")], info([GEMINI]), { onAdd });
    const panel = openPanel("Gemini CLI");
    expect(within(panel).getByRole("heading", { name: "Custom locations (0 of 8)" })).toBeTruthy();
    expect(within(panel).getByText("Folder equivalent to ~/.gemini/tmp.")).toBeInTheDocument();
    const add = within(panel).getByRole("button", { name: "Add location… for Gemini CLI" });
    expect(add).not.toHaveAttribute("aria-expanded");
    expect(add.className).toContain("min-h-[24px]");
    await act(async () => {
      fireEvent.click(add);
    });
    expect(onAdd).toHaveBeenCalledWith("gemini-cli", "data_root");
    expect(within(panel).getByRole("status")).toHaveTextContent(
      "Location added. Sources were scanned again.",
    );
    expect(within(panel).queryByRole("alert")).not.toBeInTheDocument();
  });

  it("asks for the role first when an adapter accepts more than one; Escape and Cancel close it", async () => {
    const onAdd = vi.fn(async () => ({ status: "cancelled" }) as LocationChange);
    renderView([health("OpenCode", "opencode")], info([OPENCODE]), { onAdd });
    const panel = openPanel("OpenCode");
    const add = within(panel).getByRole("button", { name: "Add location… for OpenCode" });
    fireEvent.click(add);
    expect(add).toHaveAttribute("aria-expanded", "true");
    const chooser = within(panel).getByRole("group", { name: "Location type for OpenCode" });
    expect(add).toHaveAttribute("aria-controls", chooser.id);
    const options = within(chooser).getAllByRole("button");
    expect(options.map((b) => b.textContent)).toEqual([
      "Data folder…Folder equivalent to OpenCode's data folder (e.g. on Linux ~/.local/share/opencode).",
      "Database file…An OpenCode database file, like the file OPENCODE_DB points to.",
      "Cancel",
    ]);
    expect(document.activeElement).toBe(options[0]);
    for (const b of options) expect(b.className).toContain("min-h-[24px]");
    expect(onAdd).not.toHaveBeenCalled();

    fireEvent.keyDown(chooser, { key: "Escape" });
    expect(within(panel).queryByRole("group", { name: /Location type/ })).toBeNull();
    expect(document.activeElement).toBe(add);

    fireEvent.click(add);
    fireEvent.click(within(panel).getByRole("button", { name: "Cancel" }));
    expect(within(panel).queryByRole("group", { name: /Location type/ })).toBeNull();

    fireEvent.click(add);
    await act(async () => {
      fireEvent.click(within(panel).getByRole("button", { name: /^Database file…/ }));
    });
    expect(onAdd).toHaveBeenCalledWith("opencode", "sqlite_file");
    // Cancelled dialog: nothing to announce
    expect(within(panel).queryByRole("alert")).toBeNull();
    expect(within(panel).getByRole("status")).toHaveTextContent("");
  });

  it("shows a rejection as an alert with the backend reason (no path) and keeps the list unchanged", async () => {
    const onAdd = vi.fn(
      async () =>
        ({ status: "rejected", reason: "overlaps the ConvoyLens data folder" }) as LocationChange,
    );
    renderView([health("Gemini CLI", "gemini-cli")], info([GEMINI]), { onAdd });
    const panel = openPanel("Gemini CLI");
    await act(async () => {
      fireEvent.click(within(panel).getByRole("button", { name: /^Add location…/ }));
    });
    const alert = within(panel).getByRole("alert");
    expect(alert).toHaveTextContent("Not added: overlaps the ConvoyLens data folder.");
    expect(alert.className).toContain("var(--state-error)");
    expect(alert.querySelector("svg")).toHaveAttribute("aria-hidden", "true");
    expect(within(panel).getByRole("heading", { name: "Custom locations (0 of 8)" })).toBeTruthy();
  });

  it("lists custom locations with role, explanation and status, and removes one by its stored path", async () => {
    const onRemove = vi.fn(async () => ({ status: "removed" }) as LocationChange);
    renderView(
      [
        health("OpenCode", "opencode", {
          locations: [
            {
              path: { kind: "external", path: "/synthetic/oc-data" },
              origin: { kind: "custom" },
              role: "data_root",
              status: { kind: "missing" },
            },
          ],
        }),
      ],
      info([OPENCODE]),
      { onRemove },
    );
    const panel = openPanel("OpenCode");
    const section = within(panel)
      .getByRole("heading", { name: "Custom locations (1 of 8)" })
      .closest("section") as HTMLElement;
    expect(within(section).getByTitle("/synthetic/oc-data")).toBeInTheDocument();
    expect(within(section).getByText("Data folder")).toBeInTheDocument();
    expect(within(section).getByText("Missing")).toBeInTheDocument();
    const remove = within(section).getByRole("button", { name: "Remove /synthetic/oc-data" });
    expect(remove.className).toContain("min-h-[24px]");
    await act(async () => {
      fireEvent.click(remove);
    });
    expect(onRemove).toHaveBeenCalledWith("opencode", "/synthetic/oc-data");
    expect(within(section).getByRole("status")).toHaveTextContent("Location removed.");
  });

  it("explains adapters without custom-location support and offers no Add button there", () => {
    renderView([health("Codex", "codex")], info([CODEX]), { onAdd: vi.fn() });
    const panel = openPanel("Codex");
    expect(
      within(panel).getByText(
        "Custom locations are not supported for Codex. ConvoyLens reads only its default and environment-variable locations.",
      ),
    ).toBeInTheDocument();
    expect(within(panel).queryByText(/listed above/)).toBeNull();
    expect(within(panel).queryByRole("button", { name: /Add location/ })).toBeNull();
  });

  it("disables Add at the limit of 8 and says why", () => {
    const full: CustomLocationAdapter = {
      ...GEMINI,
      locations: Array.from({ length: 8 }, (_, i) => ({
        path: `/synthetic/g-${i}`,
        display: { kind: "external" as const, path: `/synthetic/g-${i}` },
        role: "data_root" as const,
      })),
    };
    renderView([health("Gemini CLI", "gemini-cli")], info([full]), { onAdd: vi.fn() });
    const panel = openPanel("Gemini CLI");
    expect(within(panel).getByRole("button", { name: /^Add location…/ })).toBeDisabled();
    expect(within(panel).getByText("Limit of 8 reached.")).toBeInTheDocument();
  });

  it("shows the memory-mode notice with the way out, and marks changes as session-only", () => {
    renderView(
      [health("Gemini CLI", "gemini-cli")],
      info([GEMINI], { persistent: false, notice: SYNTHETIC_MEMORY_NOTICE }),
    );
    const notice = screen.getByTestId("custom-location-notice");
    expect(notice).toHaveAttribute("role", "status");
    expect(notice).toHaveTextContent(
      "Memory mode (custom location): The data folder overlaps a custom location of Hermes. Remove it from settings.json or set CONVOYLENS_DATA_DIR.",
    );
    expect(notice.textContent).not.toMatch(/:.*:/);
    const panel = openPanel("Gemini CLI");
    const storage = within(panel).getByTestId("custom-locations-storage");
    expect(storage).toHaveTextContent("the path is not saved (memory mode)");
    expect(storage).not.toHaveTextContent("kept in settings.json");
    expect(storage.className).toContain("var(--state-warn)");
  });

  it("has a role text for every role, adapter-specific where the adapter is known", () => {
    const roles: LocationRole[] = [
      "agent_root",
      "data_root",
      "sqlite_dir",
      "sqlite_file",
      "analytics_file",
      "editor_user_root",
    ];
    for (const role of roles) {
      const t = customRoleText("unknown-synthetic", role);
      expect(t.label.length).toBeGreaterThan(0);
      expect(t.hint.length).toBeGreaterThan(0);
    }
    expect(customRoleText("hermes", "agent_root").hint).toContain("~/.hermes");
    expect(customRoleText("cursor", "editor_user_root").hint).toContain("Cursor");
    expect(customRoleText("cline", "sqlite_dir").hint).toContain("sessions.db");
  });
});

describe("further Sources view cases", () => {
  it("counts rejected search locations as issues", () => {
    const h = health("OpenCode", "opencode", {
      locations: [
        {
          path: { kind: "home", rel: "x" },
          origin: { kind: "custom" },
          role: "data_root",
          status: { kind: "rejected", reason: "r" },
        },
        {
          path: { kind: "home", rel: "y" },
          origin: { kind: "default" },
          role: "data_root",
          status: { kind: "missing" },
        },
      ],
      stores: [
        {
          path: { kind: "home", rel: "z" },
          origin: { kind: "default" },
          status: { kind: "unreadable", detail: "d" },
          note: null,
        },
      ],
    });
    expect(locationIssueCount(h.locations)).toBe(1);
    expect(sourceIssueCount(h)).toBe(2);
  });

  it("no bare '0 warnings' next to source problems — the warnings card points to them", () => {
    const rejected = health("OpenCode", "opencode", {
      locations: [
        {
          path: { kind: "home", rel: "x" },
          origin: { kind: "custom" },
          role: "data_root",
          status: { kind: "rejected", reason: "r" },
        },
      ],
    });
    const { unmount } = renderView([rejected], info([]));
    const hint = screen.getByTestId("source-issues-hint");
    expect(hint).toHaveTextContent("1 location or store needs attention");
    expect(hint.className).toContain("var(--state-warn)");
    unmount();
    renderView([health("Hermes", "hermes")], info([]));
    expect(screen.queryByTestId("source-issues-hint")).toBeNull();
  });

  it("the status badge is display:contents, so its parts wrap with the origin chip", () => {
    renderView(
      [
        health("OpenCode", "opencode", {
          locations: [
            {
              path: { kind: "home", rel: ".local/share/opencode" },
              origin: { kind: "platform_default" },
              role: "data_root",
              status: { kind: "rejected", reason: "symlink below the location root" },
            },
          ],
        }),
      ],
      info([]),
    );
    const panel = openPanel("OpenCode");
    const label = within(panel).getByText("Rejected");
    const badge = label.closest("[data-status-badge]") as HTMLElement;
    expect(badge).toHaveClass("contents");
    const row = badge.parentElement as HTMLElement;
    expect(row).toHaveClass("flex-wrap");
    // chip, role, status label and detail are items of the same wrapping row
    expect(within(row).getByText("Platform")).toBeInTheDocument();
    expect(within(row).getByText("symlink below the location root")).toBeInTheDocument();
  });

  it("splits a path before its last component for the middle ellipsis", () => {
    expect(splitPathForEllipsis("~/.codex/state_5.sqlite")).toEqual({
      head: "~/.codex",
      tail: "/state_5.sqlite",
    });
    expect(splitPathForEllipsis("C:\\Users\\synthetic\\AppData\\Roaming\\Cursor\\User")).toEqual({
      head: "C:\\Users\\synthetic\\AppData\\Roaming\\Cursor",
      tail: "\\User",
    });
    expect(splitPathForEllipsis("~")).toEqual({ head: "~", tail: "" });
    expect(splitPathForEllipsis("/root")).toEqual({ head: "/root", tail: "" });
  });
});

describe("synthetic preview", () => {
  const p = buildSyntheticPreviewPayload();

  it("shows custom locations, a rejection and the memory-mode notice; everything synthetic", () => {
    const info = p.custom_locations!;
    expect(info.notice).toBe(SYNTHETIC_MEMORY_NOTICE);
    expect(info.persistent).toBe(false);
    const withEntries = info.adapters.filter((a) => a.locations.length > 0);
    expect(withEntries.length).toBeGreaterThanOrEqual(3);
    // every listed custom location also appears as a Custom search location
    for (const a of withEntries) {
      const h = p.source_health.find((x) => x.adapter_id === a.adapter_id)!;
      for (const l of a.locations) {
        expect(
          h.locations.some(
            (r) => r.origin.kind === "custom" && r.path.kind === "external" && r.path.path === l.path,
          ),
          l.path,
        ).toBe(true);
        expect(a.roles).toContain(l.role);
      }
    }
    // a rejected custom location (admission), and a load-time refusal warning (names only)
    expect(
      p.source_health.some((h) =>
        h.locations.some((l) => l.origin.kind === "custom" && l.status.kind === "rejected"),
      ),
    ).toBe(true);
    expect(p.warnings.some((w) => w.startsWith("Settings: custom location for"))).toBe(true);
    // one unknown-format warning per unknown-format store
    const unknownStores = p.source_health.flatMap((h) =>
      h.stores.filter((s) => s.status.kind === "unknown_format"),
    );
    expect(p.warnings.filter((w) => w.includes("format is not recognized"))).toHaveLength(
      unknownStores.length,
    );
    expect(p.environment_notes).toContain(SYNTHETIC_MEMORY_NOTICE);
    // more than one role somewhere (role choice); every adapter offers a role
    expect(info.adapters.some((a) => a.roles.length > 1)).toBe(true);
    expect(info.adapters.every((a) => a.roles.length > 0)).toBe(true);
    const json = JSON.stringify(info);
    expect(json).not.toMatch(/\/home\/|\/Users\/|C:\\\\Users/);
    for (const a of info.adapters) for (const l of a.locations) expect(l.path).toMatch(/^\/synthetic\//);
  });
});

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
    notify: false,
    sort: ["latest", true],
    columns: {},
    layout: { v: 2, sidebar: true, inspector: true, inspector_width: 390, timeline_height: 196 },
    ui_scale: 1.0,
    compact: false,
  };
}

describe("App wiring", () => {
  afterEach(() => {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it("browser preview: Add location… answers with the synthetic rejection, nothing is invoked", async () => {
    invokeMock.mockReset();
    render(<App testContainerSize={{ width: 1480, height: 880 }} />);
    fireEvent.click(screen.getByRole("button", { name: /^2 warnings$/ }));
    const panel = openPanel("Gemini CLI");
    await act(async () => {
      fireEvent.click(within(panel).getByRole("button", { name: /^Add location…/ }));
    });
    const reason =
      SYNTHETIC_PREVIEW_ADD_REJECTION.status === "rejected"
        ? SYNTHETIC_PREVIEW_ADD_REJECTION.reason
        : "";
    expect(within(panel).getByRole("alert")).toHaveTextContent(`Not added: ${reason}.`);
    expect(invokeMock).not.toHaveBeenCalled();
    expect(screen.getByTestId("custom-location-notice")).toBeInTheDocument();
  });

  describe("Tauri", () => {
    beforeEach(() => {
      (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
      invokeMock.mockReset();
      listenMock.mockReset();
      listenMock.mockResolvedValue(() => {});
    });

    function mockBackend(onCommand: (cmd: string, args: unknown) => unknown) {
      let queries = 0;
      invokeMock.mockImplementation((cmd: string, args: unknown) => {
        if (cmd === "app_version") return Promise.resolve("0.1.0-test");
        if (cmd === "get_settings") return Promise.resolve(defaultSettings());
        if (cmd === "set_live_paused") return Promise.resolve(undefined);
        if (cmd === "query_view") {
          queries += 1;
          return Promise.resolve({ ...buildSyntheticPreviewPayload(), fingerprint: `q${queries}` });
        }
        return Promise.resolve(onCommand(cmd, args));
      });
      return () => queries;
    }

    it("invokes pick_agent_location with adapterId and role only (no path) and refetches while paused", async () => {
      const queries = mockBackend((cmd) =>
        cmd === "pick_agent_location" ? ({ status: "added" } satisfies LocationChange) : undefined,
      );
      render(<App testContainerSize={{ width: 1480, height: 880 }} />);
      await waitFor(() => expect(screen.getByText("View Summary")).toBeInTheDocument());
      // Live updates paused: the result must still reach the view
      fireEvent.click(screen.getByRole("button", { name: "Auto-refresh on" }));
      fireEvent.click(screen.getByRole("button", { name: /^2 warnings$/ }));
      const panel = openPanel("Gemini CLI");
      const before = queries();
      await act(async () => {
        fireEvent.click(within(panel).getByRole("button", { name: /^Add location…/ }));
      });
      const calls = invokeMock.mock.calls.filter(([c]) => c === "pick_agent_location");
      expect(calls).toHaveLength(1);
      expect(calls[0][1]).toEqual({ adapterId: "gemini-cli", role: "data_root" });
      await waitFor(() => expect(queries()).toBeGreaterThan(before));
      expect(invokeMock.mock.calls.filter(([c]) => c === "save_settings_cmd")).toHaveLength(0);
    });

    it("invokes remove_agent_location with the stored path and does not refetch on rejection", async () => {
      let answer: LocationChange = { status: "removed" };
      const queries = mockBackend((cmd) => (cmd === "remove_agent_location" ? answer : undefined));
      render(<App testContainerSize={{ width: 1480, height: 880 }} />);
      await waitFor(() => expect(screen.getByText("View Summary")).toBeInTheDocument());
      fireEvent.click(screen.getByRole("button", { name: /^2 warnings$/ }));
      const panel = openPanel("OpenCode");
      const before = queries();
      await act(async () => {
        fireEvent.click(
          within(panel).getByRole("button", { name: "Remove /synthetic/opencode-data" }),
        );
      });
      const calls = invokeMock.mock.calls.filter(([c]) => c === "remove_agent_location");
      expect(calls[0][1]).toEqual({ adapterId: "opencode", path: "/synthetic/opencode-data" });
      await waitFor(() => expect(queries()).toBeGreaterThan(before));

      answer = { status: "rejected", reason: "not a custom location of this adapter" };
      const afterRemove = queries();
      await act(async () => {
        fireEvent.click(
          within(panel).getByRole("button", { name: "Remove /synthetic/opencode-data" }),
        );
      });
      expect(within(panel).getByRole("alert")).toHaveTextContent(
        "Not removed: not a custom location of this adapter.",
      );
      expect(queries()).toBe(afterRemove);
    });
  });
});
