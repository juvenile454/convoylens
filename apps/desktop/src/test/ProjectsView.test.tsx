import { fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import App from "../App";
import { buildSyntheticPreviewPayload } from "../lib/syntheticPreview";
import type { ProjectSummary, ViewPayload, ViewState } from "../lib/types";
import { ProjectsView } from "../views/ProjectsView";

const DEFAULT_VIEW: ViewState = {
  search: "",
  period: "24h",
  custom_hours: 12,
  source: "all",
  project: null,
  model: null,
  channel: null,
  group_by: "source",
};

function makeProject(name: string, idx: number, overrides: Partial<ProjectSummary> = {}): ProjectSummary {
  return {
    name,
    display_path: `/synthetic/workspace/very-long-directory-segment/${name}`,
    sessions: 2 + (idx % 5),
    subagents: idx === 0 ? 3 : 0,
    running: idx === 0 ? 1 : 0,
    open: 0,
    sources: idx === 0 ? ["Hermes", "Claude Code", "Codex", "Grok"] : ["Hermes"],
    models: ["claude-sonnet-4-6"],
    breakdown: {
      fresh_input: 10_000 * (idx + 1),
      unclassified_input: 0,
      cache_read: 5_000 * (idx + 1),
      cache_write: 1_000,
      output: 2_000,
      total: 18_000 * (idx + 1),
      cache_share: 0.3,
      cache_fraction: 0.3,
      measurable: 2,
      cache_measurable: 2,
      count: 2,
    },
    cost_usd: idx === 1 ? null : idx === 2 ? 0 : 1.25 * (idx + 1),
    estimated_cost_usd: idx === 1 ? 0.85 : null,
    lines_added: null,
    lines_removed: null,
    latest: 1_765_020_000 - idx * 300,
    cross_project_wraps: [],
    ...overrides,
  };
}

function build16ProjectPayload(): ViewPayload {
  const base = buildSyntheticPreviewPayload();
  const names = [
    "atlas-core",
    "atlas-web",
    "forge-ui",
    "helix-db",
    "convoylens",
    "delta-sync",
    "demo-api",
    "echo-proxy",
    "grid-ops",
    "kestrel-cli",
    "lumen-docs",
    "nova-bench",
    "orbit-eval",
    "pulse-trace",
    "quartz-sdk",
    "Unassigned / Scratch", // Real project literally named "Unassigned / Scratch" vs empty-string bucket
  ];
  const named = names.map((n, i) => makeProject(n, i));
  const unassigned = makeProject("", 99, {
    display_path: null,
    sessions: 3,
    running: 0,
    sources: ["Hermes"],
    cost_usd: 0.12,
  });
  return {
    ...base,
    projects: [...named, unassigned],
  };
}

describe("Projects view: local vs global search, 2 of 16 counter, no summed cost card, scratch bucket, narrow rows", () => {
  it("tracks 16 -> 2 -> 0 -> 16 projects accurately without mixing Unassigned into local search or showing a summed Recorded Cost tile", () => {
    const payload = build16ProjectPayload();
    const onOpenProject = vi.fn();

    render(
      <ProjectsView
        payload={payload}
        nowSec={1_765_020_500}
        view={DEFAULT_VIEW}
        sidebarOpen={true}
        onToggleSidebar={vi.fn()}
        onUpdateView={vi.fn()}
        onResetFilters={vi.fn()}
        onOpenProject={onOpenProject}
      />,
    );

    // No summed Recorded Cost card in Projects
    expect(screen.queryByText("Recorded Cost")).not.toBeInTheDocument();
    expect(screen.getByText(/16 projects · 3 unassigned \/ scratch sessions/)).toBeInTheDocument();
    // Multi-source overflow chip "+2" with full tooltip
    expect(screen.getAllByTitle(/Also used: Codex, Grok/).length).toBeGreaterThanOrEqual(1);
    // Estimated cost clearly separated with "Est." and measured 0 shown as "$0.00"
    expect(screen.getAllByText("Est. $0.850").length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText("$0.00").length).toBeGreaterThanOrEqual(1);

    // Filter to 2 atlas projects -> "2 of 16 projects", Unassigned hidden from local search results
    const search = screen.getByLabelText("Filter projects");
    fireEvent.change(search, { target: { value: "atlas" } });
    expect(screen.getByText("2 of 16 projects")).toBeInTheDocument();
    expect(screen.queryByText("Unassigned, Home & Scratch Sessions")).not.toBeInTheDocument();

    // Filter to 0 matches -> local Clear project search resets back to 16 without touching global filters
    fireEvent.change(search, { target: { value: "zzz-no-match" } });
    expect(screen.getByText("0 of 16 projects")).toBeInTheDocument();
    expect(screen.getByText(/No projects match local search/)).toBeInTheDocument();
    fireEvent.click(screen.getAllByLabelText("Clear project search")[0]);
    expect(screen.getByText(/16 projects/)).toBeInTheDocument();

    // Paths are toggleable on demand
    expect(screen.queryByText("/synthetic/workspace/very-long-directory-segment/atlas-core")).not.toBeInTheDocument();
    fireEvent.click(screen.getByText("Show paths"));
    expect(screen.getByText("/synthetic/workspace/very-long-directory-segment/atlas-core")).toBeInTheDocument();

    // All 5 sort buttons work. Role queries are scoped to the sort group: over the whole page
    // they compute the accessible name of every button of all 16 rows.
    const sortGroup = within(screen.getByLabelText("Sort projects"));
    for (const label of ["Tokens", "Sessions", "Cost", "A–Z", "Recent"]) {
      const btn = sortGroup.getByRole("button", { name: label });
      fireEvent.click(btn);
      expect(btn).toHaveAttribute("aria-pressed", "true");
    }

    // Opening a real project named "Unassigned / Scratch" passes its exact string, distinct from ""
    fireEvent.click(screen.getByText("Unassigned / Scratch"));
    expect(onOpenProject).toHaveBeenCalledWith("Unassigned / Scratch");
  });

  it("renders dedicated Unassigned / Scratch scope when view.project === '' without 0 of 0 or dead local search, and exposes scratch access when only unassigned exists", () => {
    const payload = build16ProjectPayload();
    const onOpenProject = vi.fn();

    const { rerender } = render(
      <ProjectsView
        payload={payload}
        nowSec={1_765_020_500}
        view={{ ...DEFAULT_VIEW, project: "" }}
        sidebarOpen={true}
        onToggleSidebar={vi.fn()}
        onUpdateView={vi.fn()}
        onResetFilters={vi.fn()}
        onOpenProject={onOpenProject}
      />,
    );

    expect(screen.getByRole("heading", { name: "Unassigned / Scratch" })).toBeInTheDocument();
    expect(screen.queryByLabelText("Filter projects")).not.toBeInTheDocument();
    expect(screen.queryByText("0 of 0")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Show all named projects" })).toBeInTheDocument();

    // Only unassigned sessions exist (0 named projects) -> direct access CTA offered
    const scratchOnlyPayload: ViewPayload = {
      ...payload,
      projects: payload.projects.filter((p) => p.name === ""),
    };
    rerender(
      <ProjectsView
        payload={scratchOnlyPayload}
        nowSec={1_765_020_500}
        view={DEFAULT_VIEW}
        sidebarOpen={true}
        onToggleSidebar={vi.fn()}
        onUpdateView={vi.fn()}
        onResetFilters={vi.fn()}
        onOpenProject={onOpenProject}
      />,
    );
    const openBtn = screen.getByRole("button", { name: "Open Unassigned / Scratch (3)" });
    fireEvent.click(openBtn);
    expect(onOpenProject).toHaveBeenCalledWith("");
  });

  it("focuses local project search on Ctrl+F in Projects and keeps local filter out of global session search when opening a project", () => {
    render(<App testContainerSize={{ width: 1280, height: 720 }} />);

    fireEvent.click(screen.getByRole("button", { name: "Projects" }));
    const localInput = screen.getByLabelText("Filter projects") as HTMLInputElement;
    fireEvent.keyDown(window, { key: "f", ctrlKey: true });
    expect(document.activeElement).toBe(localInput);

    fireEvent.change(localInput, { target: { value: "demo" } });
    // Click the project row in the Projects list (not the sidebar facet button)
    const demoMatches = screen.getAllByText("demo-api");
    fireEvent.click(demoMatches[demoMatches.length - 1]);

    // Returned to Sessions with project filter set, and global session search remains EMPTY!
    const globalSearch = screen.getByLabelText("Search sessions") as HTMLInputElement;
    expect(globalSearch.value).toBe("");
    expect(screen.getByText("Project: demo-api")).toBeInTheDocument();
  });
});
