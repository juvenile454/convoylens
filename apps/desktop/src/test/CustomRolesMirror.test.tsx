// The custom-location roles of the browser preview mirror the Rust table
// `CUSTOM_LOCATION_ROLES` (crates/convoylens-adapters/src/locations.rs), and the core-set adapters
// (Claude Code, Codex, Grok, Copilot CLI, Aider, T3 Code) offer `Add location…` with the role of
// their environment variable. All data is SYNTHETIC.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { CUSTOM_ROLES, buildSyntheticPreviewPayload } from "../lib/syntheticPreview";
import type { LocationRole } from "../lib/types";
import { customRoleText } from "../views/SourcesView";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));

import App from "../App";

/** `Role::AgentRoot` → `agent_root` (serde `rename_all = "snake_case"`). */
function snake(variant: string): string {
  return variant.replace(/([a-z])([A-Z])/g, "$1_$2").toLowerCase();
}

/** `CUSTOM_LOCATION_ROLES` parsed from the Rust source, in table order. */
function rustTable(): [string, string[]][] {
  const src = readFileSync(
    join(process.cwd(), "..", "..", "crates", "convoylens-adapters", "src", "locations.rs"),
    "utf8",
  );
  const start = src.indexOf("pub const CUSTOM_LOCATION_ROLES");
  expect(start).toBeGreaterThan(-1);
  const block = src.slice(start, src.indexOf("];", start));
  const entries: [string, string[]][] = [];
  for (const m of block.matchAll(/\(\s*"([a-z0-9-]+)",\s*&\[([^\]]*)\]/g)) {
    entries.push([m[1], [...m[2].matchAll(/Role::(\w+)/g)].map((r) => snake(r[1]))]);
  }
  return entries;
}

describe("custom-location roles", () => {
  it("the preview table mirrors CUSTOM_LOCATION_ROLES (same adapters, roles and order)", () => {
    const rust = rustTable();
    expect(rust.length).toBe(13);
    expect(Object.entries(CUSTOM_ROLES)).toEqual(rust);
  });

  it("every adapter offers a role; the core-set adapters offer their variable's role", () => {
    for (const [id, roles] of Object.entries(CUSTOM_ROLES)) {
      expect(roles.length, id).toBeGreaterThan(0);
    }
    const expected: Record<string, LocationRole[]> = {
      "claude-code": ["agent_root"],
      codex: ["agent_root", "sqlite_dir"],
      grok: ["agent_root"],
      "copilot-cli": ["agent_root"],
      aider: ["analytics_file"],
      "t3-code": ["data_root"],
    };
    for (const [id, roles] of Object.entries(expected)) {
      expect(CUSTOM_ROLES[id], id).toEqual(roles);
    }
    const info = buildSyntheticPreviewPayload().custom_locations!;
    for (const a of info.adapters) expect(a.roles, a.adapter_id).toEqual(CUSTOM_ROLES[a.adapter_id]);
  });

  it("explains each core-set role like the environment variable it replaces", () => {
    expect(customRoleText("claude-code", "agent_root").hint).toContain("CLAUDE_CONFIG_DIR");
    expect(customRoleText("codex", "agent_root").hint).toContain("CODEX_HOME");
    expect(customRoleText("codex", "sqlite_dir").hint).toContain("CODEX_SQLITE_HOME");
    expect(customRoleText("grok", "agent_root").hint).toContain("GROK_HOME");
    expect(customRoleText("copilot-cli", "agent_root").hint).toContain("COPILOT_HOME");
    expect(customRoleText("aider", "analytics_file").hint).toContain("AIDER_ANALYTICS_LOG");
    // T3 Code: the base folder (like T3CODE_HOME), not `userdata` itself.
    const t3 = customRoleText("t3-code", "data_root").hint;
    expect(t3).toContain("~/.t3");
    expect(t3).toContain("T3CODE_HOME");
  });

  it("the Sources preview shows Add location… for the core-set adapters it lists", async () => {
    render(<App testContainerSize={{ width: 1480, height: 880 }} />);
    fireEvent.click(screen.getByRole("button", { name: /^2 warnings$/ }));
    // The SYNTHETIC preview lists Codex and Claude Code among the core-set adapters.
    for (const source of ["Codex", "Claude Code"]) {
      fireEvent.click(screen.getByRole("button", { name: new RegExp(`for ${source}$`) }));
      const panel = screen.getByRole("group", { name: `${source} search locations and stores` });
      expect(
        within(panel).getByRole("button", { name: new RegExp(`^Add location… for ${source}`) }),
      ).toBeInTheDocument();
      expect(within(panel).queryByText(/has no custom locations/)).toBeNull();
    }
    // Codex has two roles: the role choice lists both, each explained.
    const codex = screen.getByRole("group", { name: "Codex search locations and stores" });
    await act(async () => {
      fireEvent.click(within(codex).getByRole("button", { name: /^Add location… for Codex/ }));
    });
    expect(within(codex).getByText(/like CODEX_HOME/)).toBeInTheDocument();
    expect(within(codex).getByText(/like CODEX_SQLITE_HOME/)).toBeInTheDocument();
  });
});
