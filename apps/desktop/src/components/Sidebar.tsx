import { ChevronDown, ChevronRight, Folder, Search, X } from "lucide-react";
import { useState } from "react";
import { DEFAULT_SOURCE_COLORS } from "../lib/format";
import type { FacetCounts, FacetEntry, ViewState } from "../lib/types";

interface SidebarProps {
  view: ViewState;
  facets: FacetCounts;
  sourceColors: Record<string, string>;
  onUpdateView: (patch: Partial<ViewState>) => void;
  onOpenProjectsView: () => void;
  showAllProjectsLink?: boolean;
  widthPx?: number;
  inDrawer?: boolean;
  onCloseDrawer?: () => void;
}

export function Sidebar({
  view,
  facets,
  sourceColors,
  onUpdateView,
  onOpenProjectsView,
  showAllProjectsLink = true,
  widthPx = 212,
  inDrawer = false,
  onCloseDrawer,
}: SidebarProps) {
  const [modelsOpen, setModelsOpen] = useState(false);

  const sourceEntries = Object.entries(facets.source).filter(
    ([name, count]) => name !== "all" && (count > 0 || view.source === name),
  );

  const realProjects = facets.project.filter((p) => p.name !== "");
  const unassignedProject = facets.project.find((p) => p.name === "") ?? null;

  return (
    <aside
      aria-label="Filters"
      style={inDrawer ? undefined : { width: `${widthPx}px` }}
      className={`flex shrink-0 flex-col gap-4 overflow-y-auto bg-[var(--bg-panel)] px-2.5 pb-6 pt-3 select-none ${
        inDrawer ? "h-full w-full" : "border-r border-[var(--border-subtle)]"
      }`}
    >
      {inDrawer && (
        <div className="flex items-center justify-between border-b border-[var(--border-subtle)] pb-2">
          <h2 className="text-[length:var(--font-heading)] font-semibold text-[var(--text-1)]">Filters</h2>
          <button
            type="button"
            onClick={onCloseDrawer}
            aria-label="Close filters"
            className="flex h-7 w-7 items-center justify-center rounded border border-transparent text-[var(--text-3)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
      )}
      {/* Sources */}
      <section>
        <h3 className="mb-1.5 px-1.5 text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
          Sources
        </h3>
        <div className="flex flex-col gap-0.5">
          <button
            type="button"
            onClick={() => onUpdateView({ source: "all" })}
            className={`flex h-7 items-center justify-between rounded px-2 text-[length:var(--font-meta)] transition-colors ${
              view.source === "all"
                ? "bg-[var(--bg-selected)] font-medium text-[var(--text-1)]"
                : "text-[var(--text-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
            }`}
          >
            <span className="flex items-center gap-2 truncate">
              <span className="inline-block h-2 w-2 rounded-[2px] border border-[var(--text-3)]" />
              <span>All sources</span>
            </span>
            <span className="font-mono-num text-[length:var(--font-meta)] text-[var(--text-3)]">
              {facets.source["all"] ?? 0}
            </span>
          </button>

          {sourceEntries.map(([name, count]) => {
            const active = view.source === name;
            const color = sourceColors[name] ?? DEFAULT_SOURCE_COLORS[name] ?? "#8e9db2";
            return (
              <button
                key={name}
                type="button"
                onClick={() => onUpdateView({ source: active ? "all" : name })}
                className={`flex h-7 items-center justify-between rounded px-2 text-[length:var(--font-meta)] transition-colors ${
                  active
                    ? "bg-[var(--bg-selected)] font-medium text-[var(--text-1)]"
                    : "text-[var(--text-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
                }`}
              >
                <span className="flex items-center gap-2 truncate">
                  <span
                    className="inline-block h-2 w-2 shrink-0 rounded-[2px]"
                    style={{ backgroundColor: color }}
                  />
                  <span className="truncate">{name}</span>
                </span>
                <span className="font-mono-num text-[length:var(--font-meta)] text-[var(--text-3)]">{count}</span>
              </button>
            );
          })}
        </div>
      </section>

      {/* Projects (polished dedicated section) */}
      <ProjectsFacetSection
        projects={realProjects}
        unassigned={unassignedProject}
        selected={view.project}
        onToggle={(val) => onUpdateView({ project: view.project === val ? null : val })}
        onOpenProjectsView={onOpenProjectsView}
        showAllLink={showAllProjectsLink}
      />

      {/* Channels */}
      <FacetSection
        title="Channels"
        entries={facets.channel}
        selected={view.channel}
        onToggle={(val) => onUpdateView({ channel: view.channel === val ? null : val })}
      />

      {/* Models (collapsed by default; signals active selection even while collapsed) */}
      <section>
        <button
          type="button"
          onClick={() => setModelsOpen((o) => !o)}
          aria-expanded={modelsOpen}
          className="mb-1.5 flex min-h-[24px] w-full items-center justify-between px-1.5 text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase hover:text-[var(--text-1)]"
        >
          <span className="flex items-center gap-1.5">
            <span>Models ({facets.model.length})</span>
            {!modelsOpen && view.model !== null && (
              <span className="rounded bg-[var(--bg-selected)] px-1.5 py-0.5 text-[length:var(--font-meta)] font-medium text-[var(--text-1)] normal-case">
                1 active
              </span>
            )}
          </span>
          {modelsOpen ? <ChevronDown className="h-3.5 w-3.5" /> : <ChevronRight className="h-3.5 w-3.5" />}
        </button>
        {modelsOpen && (
          <FacetList
            entries={facets.model}
            selected={view.model}
            onToggle={(val) => onUpdateView({ model: view.model === val ? null : val })}
          />
        )}
      </section>
    </aside>
  );
}

function ProjectsFacetSection({
  projects,
  unassigned,
  selected,
  onToggle,
  onOpenProjectsView,
  showAllLink,
}: {
  projects: FacetEntry[];
  unassigned: FacetEntry | null;
  selected: string | null;
  onToggle: (val: string) => void;
  onOpenProjectsView: () => void;
  showAllLink: boolean;
}) {
  const [expanded, setExpanded] = useState(false);
  const [query, setQuery] = useState("");
  const [searchOpen, setSearchOpen] = useState(false);
  const LIMIT = 8;

  if (projects.length === 0 && !unassigned && selected === null) return null;

  const trimmed = query.trim().toLowerCase();
  const matching = trimmed
    ? projects.filter((p) => p.name.toLowerCase().includes(trimmed))
    : projects;

  const visible = expanded || trimmed ? matching : matching.slice(0, LIMIT);
  const hiddenCount = matching.length - visible.length;

  return (
    <section>
      <div className="mb-1.5 flex items-center justify-between px-1.5">
        <span className="text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
          Projects ({projects.length})
        </span>
        <div className="flex items-center gap-1.5">
          {expanded && projects.length > LIMIT && (
            <button
              type="button"
              onClick={() => {
                setSearchOpen((v) => !v);
                if (searchOpen) setQuery("");
              }}
              aria-label="Search projects in sidebar"
              title="Filter projects in sidebar"
              className={`flex h-6 min-h-[24px] w-6 min-w-[24px] items-center justify-center rounded transition-colors ${
                searchOpen || query
                  ? "bg-[var(--bg-selected)] text-[var(--text-1)]"
                  : "text-[var(--text-3)] hover:text-[var(--text-1)]"
              }`}
            >
              <Search className="h-3 w-3" aria-hidden="true" />
            </button>
          )}
          {showAllLink && (
            <button
              type="button"
              onClick={onOpenProjectsView}
              className="min-h-[24px] px-1 text-[length:var(--font-meta)] font-medium text-[var(--text-3)] hover:text-[var(--state-running)]"
              title="Open full Projects overview"
            >
              All →
            </button>
          )}
        </div>
      </div>

      {expanded && searchOpen && (
        <div className="relative mb-1.5">
          <input
            type="text"
            aria-label="Filter projects in sidebar"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Filter projects…"
            className="h-6.5 w-full rounded border border-[var(--border-control)] bg-[var(--bg-app)] pl-2 pr-6 text-[length:var(--font-meta)] text-[var(--text-1)] placeholder-[var(--text-3)]"
          />
          {query && (
            <button
              type="button"
              aria-label="Clear sidebar project filter"
              onClick={() => setQuery("")}
              className="absolute right-0 top-0 flex h-6 min-h-[24px] w-6 min-w-[24px] items-center justify-center text-[var(--text-3)] hover:text-[var(--text-1)]"
            >
              <X className="h-3 w-3" aria-hidden="true" />
            </button>
          )}
        </div>
      )}

      <div
        className={`flex flex-col gap-0.5 ${
          expanded || trimmed ? "max-h-56 overflow-y-auto pr-0.5" : ""
        }`}
      >
        {visible.map((entry) => {
          const active = selected === entry.name;
          return (
            <button
              key={entry.name}
              type="button"
              onClick={() => onToggle(entry.name)}
              title={entry.name}
              className={`flex h-7 items-center justify-between rounded px-2 text-[length:var(--font-meta)] transition-colors ${
                active
                  ? "bg-[var(--bg-selected)] font-medium text-[var(--text-1)]"
                  : "text-[var(--text-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
              }`}
            >
              <span className="flex min-w-0 items-center gap-1.5">
                <Folder
                  className={`h-3 w-3 shrink-0 ${active ? "text-[var(--state-running)]" : "text-[var(--text-3)]"}`}
                />
                <span className="truncate">{entry.name}</span>
              </span>
              <span className="font-mono-num ml-2 shrink-0 text-[length:var(--font-meta)] text-[var(--text-3)]">
                {entry.count}
              </span>
            </button>
          );
        })}

        {matching.length === 0 && trimmed && (
          <div className="px-2 py-1.5 text-[length:var(--font-meta)] text-[var(--text-3)]">No matching projects</div>
        )}
      </div>

      {hiddenCount > 0 && !trimmed && (
        <button
          type="button"
          onClick={() => setExpanded(true)}
          className="mt-1 min-h-[24px] px-2 py-0.5 text-left text-[length:var(--font-meta)] text-[var(--text-3)] hover:text-[var(--text-1)]"
        >
          Show +{hiddenCount} more…
        </button>
      )}
      {expanded && !trimmed && projects.length > LIMIT && (
        <button
          type="button"
          onClick={() => setExpanded(false)}
          className="mt-1 min-h-[24px] px-2 py-0.5 text-left text-[length:var(--font-meta)] text-[var(--text-3)] hover:text-[var(--text-1)]"
        >
          Show less
        </button>
      )}

      {/* Unassigned / Home / Scratch cleanly separated */}
      {unassigned && !trimmed && (
        <div className="mt-1.5 border-t border-[var(--border-subtle)] pt-1.5">
          <button
            type="button"
            onClick={() => onToggle("")}
            title="Sessions run in home directory, temporary scratch folders, or without cwd"
            className={`flex h-7 w-full items-center justify-between rounded px-2 text-[length:var(--font-meta)] transition-colors ${
              selected === ""
                ? "bg-[var(--bg-selected)] font-medium text-[var(--text-1)]"
                : "text-[var(--text-3)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
            }`}
          >
            <span className="truncate italic">Unassigned / Scratch</span>
            <span className="font-mono-num ml-2 shrink-0 text-[length:var(--font-meta)] text-[var(--text-3)]">
              {unassigned.count}
            </span>
          </button>
        </div>
      )}
    </section>
  );
}

function FacetSection({
  title,
  entries,
  selected,
  emptyLabel,
  onToggle,
}: {
  title: string;
  entries: FacetEntry[];
  selected: string | null;
  emptyLabel?: string;
  onToggle: (val: string) => void;
}) {
  if (entries.length === 0 && selected === null) return null;
  return (
    <section>
      <h3 className="mb-1.5 px-1.5 text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
        {title}
      </h3>
      <FacetList
        entries={entries}
        selected={selected}
        emptyLabel={emptyLabel}
        onToggle={onToggle}
      />
    </section>
  );
}

function FacetList({
  entries,
  selected,
  emptyLabel,
  onToggle,
}: {
  entries: FacetEntry[];
  selected: string | null;
  emptyLabel?: string;
  onToggle: (val: string) => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const [filter, setFilter] = useState("");
  const LIMIT = 6;

  const filtered = filter.trim()
    ? entries.filter((e) =>
        (e.name || emptyLabel || "").toLowerCase().includes(filter.trim().toLowerCase()),
      )
    : entries;

  const visible = expanded ? filtered : filtered.slice(0, LIMIT);
  const hiddenCount = filtered.length - visible.length;

  return (
    <div className="flex flex-col gap-0.5">
      {expanded && entries.length > LIMIT && (
        <input
          type="text"
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          placeholder="Filter…"
          className="mb-1 h-6 rounded border border-[var(--border-control)] bg-[var(--bg-app)] px-2 text-[length:var(--font-meta)] text-[var(--text-1)] placeholder-[var(--text-3)] focus:border-[var(--border-control-hi)]"
        />
      )}
      <div className={expanded ? "max-h-48 overflow-y-auto pr-0.5" : ""}>
        {visible.map((entry) => {
          const active = selected === entry.name;
          const label = entry.name === "" ? (emptyLabel ?? "(none)") : entry.name;
          return (
            <button
              key={entry.name || "__empty__"}
              type="button"
              onClick={() => onToggle(entry.name)}
              title={label}
              className={`flex h-7 w-full items-center justify-between rounded px-2 text-[length:var(--font-meta)] transition-colors ${
                active
                  ? "bg-[var(--bg-selected)] font-medium text-[var(--text-1)]"
                  : "text-[var(--text-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
              }`}
            >
              <span className={`truncate ${entry.name === "" ? "italic text-[var(--text-3)]" : ""}`}>
                {label}
              </span>
              <span className="font-mono-num ml-2 text-[length:var(--font-meta)] text-[var(--text-3)]">{entry.count}</span>
            </button>
          );
        })}
      </div>
      {hiddenCount > 0 && (
        <button
          type="button"
          onClick={() => setExpanded(true)}
          className="mt-0.5 min-h-[24px] px-2 py-0.5 text-left text-[length:var(--font-meta)] text-[var(--text-3)] hover:text-[var(--text-1)]"
        >
          +{hiddenCount} more…
        </button>
      )}
      {expanded && entries.length > LIMIT && (
        <button
          type="button"
          onClick={() => {
            setExpanded(false);
            setFilter("");
          }}
          className="mt-0.5 min-h-[24px] px-2 py-0.5 text-left text-[length:var(--font-meta)] text-[var(--text-3)] hover:text-[var(--text-1)]"
        >
          Show less
        </button>
      )}
    </div>
  );
}
