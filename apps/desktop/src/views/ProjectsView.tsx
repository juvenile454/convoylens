import { ArrowRight, Folder, FolderOpen, Search, X } from "lucide-react";
import { useMemo, useState } from "react";
import { ActiveFiltersBar } from "../components/ActiveFiltersBar";
import { EmptyStatePanel } from "../components/EmptyStatePanel";
import { PeriodSelector } from "../components/PeriodSelector";
import { ViewToolbar } from "../components/ViewToolbar";
import { projectTotals } from "../lib/accounting";
import type { ViewEmptyDecision } from "../lib/emptyState";
import {
  DEFAULT_SOURCE_COLORS,
  formatDateTime,
  formatPercent,
  formatPeriodLabel,
  formatRelative,
  formatTokens,
  formatUsd,
} from "../lib/format";
import type { MainView, ProjectSummary, ViewPayload, ViewState } from "../lib/types";

type ProjectSort = "recent" | "tokens" | "sessions" | "cost" | "name";

interface ProjectsViewProps {
  payload: ViewPayload;
  nowSec: number;
  view: ViewState;
  displayedView?: ViewState;
  emptyDecision?: ViewEmptyDecision;
  activeView?: MainView;
  customPeriodRequestSeq?: number;
  sidebarOpen: boolean;
  onToggleSidebar: () => void;
  filtersTriggerRef?: React.RefObject<HTMLButtonElement | null>;
  projectSearchInputRef?: React.RefObject<HTMLInputElement | null>;
  onUpdateView: (patch: Partial<ViewState>) => void;
  onResetFilters: () => void;
  onOpenProject: (projectName: string) => void;
}

export function ProjectsView({
  payload,
  nowSec,
  view,
  displayedView,
  emptyDecision,
  activeView = "projects",
  customPeriodRequestSeq = 0,
  sidebarOpen,
  onToggleSidebar,
  filtersTriggerRef,
  projectSearchInputRef,
  onUpdateView,
  onResetFilters,
  onOpenProject,
}: ProjectsViewProps) {
  const effectiveDisplayedView = displayedView ?? view;
  const [filter, setFilter] = useState("");
  const [sortBy, setSortBy] = useState<ProjectSort>("recent");
  const [showUnassigned, setShowUnassigned] = useState(true);
  const [showPaths, setShowPaths] = useState(false);

  const filteringUnassigned = view.project === "";

  // 1) Apply active global project filter first (backend project list deliberately ignores view.project).
  const namedProjects = useMemo(
    () =>
      payload.projects.filter(
        (p) => p.name !== "" && (view.project === null || view.project === p.name),
      ),
    [payload.projects, view.project],
  );

  const unassigned = useMemo(() => {
    if (view.project !== null && view.project !== "") return null;
    return payload.projects.find((p) => p.name === "") ?? null;
  }, [payload.projects, view.project]);

  // 2) Apply local project search on top of namedProjects ONLY (never mixes Unassigned into local search).
  const localQuery = filter.trim().toLowerCase();
  const visibleProjects = useMemo(() => {
    const list = namedProjects.filter((p) => {
      if (!localQuery) return true;
      return (
        p.name.toLowerCase().includes(localQuery) ||
        (p.display_path ?? "").toLowerCase().includes(localQuery) ||
        p.sources.some((s) => s.toLowerCase().includes(localQuery)) ||
        p.models.some((m) => m.toLowerCase().includes(localQuery))
      );
    });

    const sorted = [...list];
    sorted.sort((a, b) => {
      if (sortBy === "recent") {
        const ra = a.running + a.open > 0 ? 0 : 1;
        const rb = b.running + b.open > 0 ? 0 : 1;
        if (ra !== rb) return ra - rb;
        return (b.latest ?? 0) - (a.latest ?? 0);
      }
      if (sortBy === "tokens") return b.breakdown.total - a.breakdown.total;
      if (sortBy === "sessions") return b.sessions - a.sessions;
      if (sortBy === "cost") {
        const ca = a.cost_usd ?? a.estimated_cost_usd ?? -1;
        const cb = b.cost_usd ?? b.estimated_cost_usd ?? -1;
        return cb - ca;
      }
      return a.name.localeCompare(b.name);
    });
    return sorted;
  }, [namedProjects, localQuery, sortBy]);

  const hasGlobalAttributeFilters =
    view.source !== "all" ||
    view.project !== null ||
    view.channel !== null ||
    view.model !== null ||
    view.search.trim().length > 0;

  // KPIs follow the visible selection (NO summed Recorded Cost tile in Projects!).
  // Wrapper rows are counted once across the selected projects (`projectTotals`).
  const totals = useMemo(() => {
    const scope = filteringUnassigned ? (unassigned ? [unassigned] : []) : visibleProjects;
    return projectTotals(scope);
  }, [filteringUnassigned, unassigned, visibleProjects]);

  const maxTokens = useMemo(
    () => Math.max(1, ...visibleProjects.map((p) => p.breakdown.total)),
    [visibleProjects],
  );

  // Explicit denominator (named projects before local search) and numerator (after local search)
  const headingSub = filteringUnassigned
    ? unassigned
      ? `${unassigned.sessions} unassigned / scratch ${unassigned.sessions === 1 ? "session" : "sessions"}`
      : "No unassigned / scratch sessions in the active view"
    : localQuery
      ? `${visibleProjects.length} of ${namedProjects.length} ${namedProjects.length === 1 ? "project" : "projects"}`
      : `${namedProjects.length} ${namedProjects.length === 1 ? "project" : "projects"}${
          unassigned
            ? ` · ${unassigned.sessions} unassigned / scratch ${unassigned.sessions === 1 ? "session" : "sessions"}`
            : ""
        }`;

  const onlyUnassignedExists =
    !filteringUnassigned && namedProjects.length === 0 && unassigned !== null;

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-[var(--bg-app)]">
      <ViewToolbar
        ariaLabel="Projects toolbar"
        periodSlot={
          <PeriodSelector
            view={view}
            activeView={activeView}
            periodCounts={payload.facets.period}
            onUpdateView={onUpdateView}
            customRequestSeq={customPeriodRequestSeq}
          />
        }
        filtersSlot={
          <ActiveFiltersBar
            view={view}
            sidebarOpen={sidebarOpen}
            onToggleSidebar={onToggleSidebar}
            filtersTriggerRef={filtersTriggerRef}
            onUpdateView={onUpdateView}
            onResetFilters={onResetFilters}
          />
        }
        controlsSlot={
          !filteringUnassigned ? (
            <div className="flex flex-wrap items-center gap-2">
              {/* Local Project Search (Ctrl+F targets this input while in Projects) */}
              <div className="relative">
                <Search
                  className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--text-3)]"
                  aria-hidden="true"
                />
                <input
                  ref={projectSearchInputRef}
                  type="text"
                  value={filter}
                  onChange={(e) => setFilter(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Escape" && filter) {
                      e.stopPropagation();
                      setFilter("");
                    }
                  }}
                  aria-label="Filter projects"
                  placeholder="Filter name, path, agent…"
                  className="h-7 w-60 rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-app)] text-ellipsis pl-8 pr-7 text-[length:var(--font-meta)] text-[var(--text-1)] placeholder-[var(--text-3)]"
                />
                {filter && (
                  <button
                    type="button"
                    onClick={() => setFilter("")}
                    className="absolute right-0.5 top-0.5 flex h-6 min-h-[24px] w-6 min-w-[24px] items-center justify-center rounded text-[var(--text-3)] hover:text-[var(--text-1)]"
                    aria-label="Clear project search"
                  >
                    <X className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                )}
              </div>

              {/* Sort selector (all 5 sort modes preserved) */}
              <div
                role="group"
                aria-label="Sort projects"
                className="flex overflow-hidden rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-app)]"
              >
                {(
                  [
                    ["recent", "Recent"],
                    ["tokens", "Tokens"],
                    ["sessions", "Sessions"],
                    ["cost", "Cost"],
                    ["name", "A–Z"],
                  ] as [ProjectSort, string][]
                ).map(([k, label]) => (
                  <button
                    key={k}
                    type="button"
                    aria-pressed={sortBy === k}
                    onClick={() => setSortBy(k)}
                    className={`min-h-[26px] px-2 py-0.5 text-[length:var(--font-meta)] transition-colors ${
                      sortBy === k
                        ? "bg-[var(--bg-selected)] font-medium text-[var(--text-1)]"
                        : "text-[var(--text-3)] hover:bg-[var(--bg-raised)] hover:text-[var(--text-1)]"
                    }`}
                  >
                    {label}
                  </button>
                ))}
              </div>

              <button
                type="button"
                aria-pressed={showPaths}
                onClick={() => setShowPaths((v) => !v)}
                className={`min-h-[28px] rounded-[var(--radius-sm)] border px-2 text-[length:var(--font-meta)] transition-colors ${
                  showPaths
                    ? "border-[var(--border-control-hi)] bg-[var(--bg-selected)] text-[var(--text-1)]"
                    : "border-[var(--border-control)] bg-[var(--bg-raised)] text-[var(--text-2)] hover:border-[var(--border-control-hi)] hover:text-[var(--text-1)]"
                }`}
              >
                {showPaths ? "Hide paths" : "Show paths"}
              </button>
            </div>
          ) : (
            <button
              type="button"
              onClick={() => onUpdateView({ project: null })}
              className="min-h-[28px] rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-2.5 text-[length:var(--font-meta)] text-[var(--text-1)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-hover)]"
            >
              Show all named projects
            </button>
          )
        }
      />

      <div className="@container min-h-0 flex-1 overflow-y-auto p-4 @[47.5rem]:p-5">
        <div className="mx-auto flex max-w-6xl flex-col gap-4 pb-4">
          {/* Header with explicit numerator/denominator */}
          <div className="flex flex-wrap items-baseline justify-between gap-2">
            <div>
              <h1 className="text-[length:var(--font-title)] font-semibold text-[var(--text-1)]">
                {filteringUnassigned ? "Unassigned / Scratch" : "Projects"}
              </h1>
              <p className="mt-0.5 font-mono-num text-[length:var(--font-meta)] text-[var(--text-3)]">
                {headingSub}
              </p>
            </div>
            {localQuery && !filteringUnassigned && (
              <button
                type="button"
                onClick={() => setFilter("")}
                className="min-h-[26px] rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-2.5 text-[length:var(--font-meta)] text-[var(--text-2)] hover:border-[var(--border-control-hi)] hover:text-[var(--text-1)]"
              >
                Clear project search
              </button>
            )}
          </div>

          {/* 3-card Summary Strip (NO summed Recorded Cost card) */}
          <div className="grid grid-cols-1 gap-3 @[32.5rem]:grid-cols-3">
            <SummaryCard
              label={filteringUnassigned ? "Scope" : "Tracked Projects"}
              value={filteringUnassigned ? "Unassigned" : String(visibleProjects.length)}
              sub={
                filteringUnassigned
                  ? "Home, scratch & no-cwd sessions"
                  : localQuery
                    ? `of ${namedProjects.length} named${
                        totals.activeProjects > 0 ? ` · ${totals.activeProjects} active` : ""
                      }`
                    : totals.activeProjects > 0
                      ? `${totals.activeProjects} active right now`
                      : "No project currently running"
              }
              accentMint={!filteringUnassigned && totals.activeProjects > 0}
            />
            <SummaryCard
              label={filteringUnassigned ? "Unassigned Sessions" : "Visible Sessions"}
              value={totals.sessions.toLocaleString("en-US")}
              sub={formatPeriodLabel(
                effectiveDisplayedView.period,
                effectiveDisplayedView.custom_hours,
              )}
            />
            <SummaryCard
              label={filteringUnassigned ? "Unassigned Tokens" : "Visible Tokens"}
              value={formatTokens(totals.measurable > 0 ? totals.tokens : null)}
              sub={
                totals.totalCount > 0
                  ? `${totals.measurable} of ${totals.totalCount} measured`
                  : "Measured own tokens"
              }
            />
          </div>

          {/* Project List or Empty State */}
          {visibleProjects.length === 0 && !(filteringUnassigned && unassigned) ? (
            localQuery ? (
              <div className="flex flex-col items-center justify-center gap-2 rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)] py-10 text-center">
                <Folder className="h-7 w-7 text-[var(--text-3)]" aria-hidden="true" />
                <p className="text-[length:var(--font-table)] text-[var(--text-2)]">
                  No projects match local search &ldquo;{filter}&rdquo;.
                </p>
                <button
                  type="button"
                  onClick={() => setFilter("")}
                  className="mt-1 min-h-[30px] rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-selected)] px-3 py-1.5 text-[length:var(--font-table)] text-[var(--text-1)] hover:border-[var(--border-control-hi)]"
                >
                  Clear project search
                </button>
              </div>
            ) : onlyUnassignedExists ? (
              <div className="flex flex-col items-center justify-center gap-2 rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)] py-8 text-center">
                <Folder className="h-7 w-7 text-[var(--text-3)]" aria-hidden="true" />
                <p className="text-[length:var(--font-table)] text-[var(--text-1)]">
                  Only unassigned / scratch sessions exist in this view.
                </p>
                <p className="text-[length:var(--font-meta)] text-[var(--text-3)]">
                  Open the Unassigned / Scratch bucket below to inspect those sessions directly.
                </p>
                <button
                  type="button"
                  onClick={() => onOpenProject("")}
                  className="mt-1 min-h-[30px] rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-selected)] px-3.5 py-1.5 text-[length:var(--font-table)] font-medium text-[var(--text-1)] hover:border-[var(--border-control-hi)]"
                >
                  Open Unassigned / Scratch ({unassigned.sessions})
                </button>
              </div>
            ) : emptyDecision &&
              (emptyDecision.kind === "outside-period" || emptyDecision.kind === "no-matches") ? (
              <div className="rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)]">
                <EmptyStatePanel
                  decision={emptyDecision}
                  onShowAllTime={() => onUpdateView({ period: "all" })}
                  onClearFilters={onResetFilters}
                />
              </div>
            ) : (
              <div className="flex flex-col items-center justify-center gap-2 rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)] py-10 text-center">
                <Folder className="h-7 w-7 text-[var(--text-3)]" aria-hidden="true" />
                <p className="text-[length:var(--font-table)] text-[var(--text-2)]">
                  {hasGlobalAttributeFilters
                    ? "No projects match the active global filters."
                    : `No projects have activity in ${formatPeriodLabel(effectiveDisplayedView.period, effectiveDisplayedView.custom_hours)}.`}
                </p>
                <div className="mt-1 flex flex-wrap items-center justify-center gap-2">
                  {hasGlobalAttributeFilters && (
                    <button
                      type="button"
                      onClick={onResetFilters}
                      className="min-h-[30px] rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-3 py-1.5 text-[length:var(--font-table)] text-[var(--text-1)] hover:border-[var(--border-control-hi)]"
                    >
                      Clear filters
                    </button>
                  )}
                  {effectiveDisplayedView.period !== "all" &&
                    (payload.facets.period["all"] ?? 0) > 0 && (
                      <button
                        type="button"
                        onClick={() => onUpdateView({ period: "all" })}
                        className="min-h-[30px] rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-selected)] px-3 py-1.5 text-[length:var(--font-table)] text-[var(--text-1)] hover:border-[var(--border-control-hi)]"
                      >
                        Show all time
                      </button>
                    )}
                </div>
              </div>
            )
          ) : visibleProjects.length > 0 ? (
            <div className="overflow-hidden rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)]">
              {/* Wide Table Header (only shown at >= 760px container width; narrow view uses 2-line responsive rows without horizontal scroll) */}
              <div className="hidden @[47.5rem]:grid @[47.5rem]:grid-cols-[minmax(11.875rem,1.5fr)_minmax(7.5rem,0.9fr)_4.25rem_9.25rem_6.75rem_4.25rem_1.375rem] items-center border-b border-[var(--border-subtle)] bg-[var(--bg-raised)]/70 px-4 py-2 text-[length:var(--font-meta)] font-medium text-[var(--text-3)] select-none">
                <span>Project</span>
                <span>Agents</span>
                <span className="text-right">Sessions</span>
                <span className="text-right">Tokens &amp; Cache</span>
                <span className="text-right">Cost</span>
                <span className="text-right">Last</span>
                <span />
              </div>

              <div className="divide-y divide-[var(--border-subtle)]/60">
                {visibleProjects.map((proj) => (
                  <ProjectRow
                    key={proj.name}
                    proj={proj}
                    nowSec={nowSec}
                    maxTokens={maxTokens}
                    showPaths={showPaths}
                    sourceColors={payload.source_colors}
                    onOpen={() => onOpenProject(proj.name)}
                  />
                ))}
              </div>
            </div>
          ) : null}

          {/* Unassigned / Home / Scratch bucket cleanly separated at bottom (never matched by local project search) */}
          {unassigned && !localQuery && (
            <div className="rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)]">
              <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
                <div className="flex min-w-0 items-center gap-2.5">
                  <Folder className="h-4 w-4 shrink-0 text-[var(--text-3)]" aria-hidden="true" />
                  <div className="min-w-0">
                    <div className="text-[length:var(--font-table)] font-medium text-[var(--text-1)]">
                      Unassigned, Home &amp; Scratch Sessions
                    </div>
                    <div className="text-[length:var(--font-meta)] text-[var(--text-3)]">
                      Sessions run directly in your home directory, temporary scratch folders, or
                      without a working directory
                    </div>
                  </div>
                </div>

                <div className="flex flex-wrap items-center gap-3">
                  <span className="font-mono-num text-[length:var(--font-meta)] text-[var(--text-2)]">
                    {unassigned.sessions} {unassigned.sessions === 1 ? "session" : "sessions"} ·{" "}
                    {formatTokens(
                      unassigned.breakdown.measurable > 0 ? unassigned.breakdown.total : null,
                    )}
                  </span>
                  <button
                    type="button"
                    onClick={() => setShowUnassigned((s) => !s)}
                    className="min-h-[26px] text-[length:var(--font-meta)] text-[var(--text-3)] hover:text-[var(--text-1)]"
                  >
                    {showUnassigned ? "Hide details" : "Show details"}
                  </button>
                  <button
                    type="button"
                    onClick={() => onOpenProject("")}
                    className="flex min-h-[28px] items-center gap-1 rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-2.5 py-1 text-[length:var(--font-meta)] text-[var(--text-1)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-selected)]"
                  >
                    <span>Inspect</span>
                    <ArrowRight className="h-3 w-3" aria-hidden="true" />
                  </button>
                </div>
              </div>

              {showUnassigned && (
                <div className="flex flex-wrap items-center gap-2.5 border-t border-[var(--border-subtle)]/70 px-4 py-2 text-[length:var(--font-meta)] text-[var(--text-3)]">
                  <span>Agents:</span>
                  {unassigned.sources.map((src) => {
                    const color =
                      payload.source_colors[src] ?? DEFAULT_SOURCE_COLORS[src] ?? "#8e9db2";
                    return (
                      <span
                        key={src}
                        className="inline-flex items-center gap-1.5 rounded bg-[var(--bg-raised)] px-2 py-0.5 text-[var(--text-2)]"
                      >
                        <span
                          className="h-2 w-2 rounded-[2px]"
                          style={{ backgroundColor: color }}
                        />
                        {src}
                      </span>
                    );
                  })}
                  {unassigned.cost_usd !== null && (
                    <span className="font-mono-num ml-auto text-[var(--text-2)]">
                      Cost {formatUsd(unassigned.cost_usd)}
                    </span>
                  )}
                </div>
              )}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

function ProjectSources({
  sources,
  sourceColors,
  maxVisible = 3,
}: {
  sources: string[];
  sourceColors: Record<string, string>;
  maxVisible?: number;
}) {
  const shown = sources.slice(0, maxVisible);
  const hidden = sources.slice(maxVisible);
  return (
    <div className="flex flex-wrap items-center gap-1">
      {shown.map((src) => {
        const color = sourceColors[src] ?? DEFAULT_SOURCE_COLORS[src] ?? "#8e9db2";
        return (
          <span
            key={src}
            title={src}
            className="inline-flex items-center gap-1 rounded bg-[var(--bg-raised)] px-1.5 py-0.5 text-[length:var(--font-meta)] text-[var(--text-2)]"
          >
            <span className="h-1.5 w-1.5 rounded-[1px]" style={{ backgroundColor: color }} />
            <span className="max-w-[5.125rem] truncate">{src}</span>
          </span>
        );
      })}
      {hidden.length > 0 && (
        <span
          title={`Also used: ${hidden.join(", ")}`}
          className="font-mono-num rounded border border-[var(--border-subtle)] bg-[var(--bg-app)] px-1.5 py-0.5 text-[length:var(--font-meta)] text-[var(--text-3)]"
        >
          +{hidden.length}
        </span>
      )}
    </div>
  );
}

function ProjectRow({
  proj,
  nowSec,
  maxTokens,
  showPaths,
  sourceColors,
  onOpen,
}: {
  proj: ProjectSummary;
  nowSec: number;
  maxTokens: number;
  showPaths: boolean;
  sourceColors: Record<string, string>;
  onOpen: () => void;
}) {
  const isLive = proj.running > 0 || proj.open > 0;
  const tok = proj.breakdown.total;
  const barWidth = tok > 0 ? Math.max(4, Math.round((tok / maxTokens) * 100)) : 0;
  const costDisplay = proj.cost_usd ?? proj.estimated_cost_usd;
  const costIsEst = proj.cost_usd === null && proj.estimated_cost_usd !== null;
  const exactLast = proj.latest ? formatDateTime(proj.latest) : undefined;
  const diffText =
    (proj.lines_added ?? 0) > 0 || (proj.lines_removed ?? 0) > 0
      ? [
          proj.lines_added !== null ? `+${proj.lines_added}` : null,
          proj.lines_removed !== null ? `-${proj.lines_removed}` : null,
        ]
          .filter(Boolean)
          .join("/")
      : null;

  return (
    <button
      type="button"
      onClick={onOpen}
      className="group flex w-full flex-col gap-1.5 px-4 py-3 text-left transition-colors hover:bg-[var(--bg-hover)] @[47.5rem]:grid @[47.5rem]:grid-cols-[minmax(11.875rem,1.5fr)_minmax(7.5rem,0.9fr)_4.25rem_9.25rem_6.75rem_4.25rem_1.375rem] @[47.5rem]:items-center @[47.5rem]:gap-0"
    >
      {/* Row 1 (narrow) / Col 1 (wide): Name + Status + optional Path */}
      <div className="flex min-w-0 items-center justify-between gap-2 @[47.5rem]:pr-3">
        <div className="flex min-w-0 items-center gap-2.5">
          {isLive ? (
            <FolderOpen className="h-4 w-4 shrink-0 text-[var(--state-running)]" aria-hidden="true" />
          ) : (
            <Folder
              className="h-4 w-4 shrink-0 text-[var(--text-3)] group-hover:text-[var(--text-1)]"
              aria-hidden="true"
            />
          )}
          <div className="min-w-0">
            <div className="flex items-center gap-2">
              <span className="truncate text-[length:var(--font-table)] font-medium text-[var(--text-1)]">
                {proj.name}
              </span>
              {proj.running > 0 && (
                <span className="shrink-0 rounded bg-[var(--state-running-bg)] px-1.5 py-0.5 text-[length:var(--font-meta)] font-medium text-[var(--state-running)]">
                  {proj.running} running
                </span>
              )}
              {proj.running === 0 && proj.open > 0 && (
                <span className="shrink-0 rounded bg-[var(--state-running-bg)] px-1.5 py-0.5 text-[length:var(--font-meta)] font-medium text-[var(--state-running)]">
                  {proj.open} open
                </span>
              )}
            </div>
            {(showPaths || diffText) && (
              <div className="mt-0.5 flex items-center gap-2 text-[length:var(--font-meta)] text-[var(--text-3)]">
                {showPaths && proj.display_path && (
                  <span className="font-mono-num truncate" title={proj.display_path}>
                    {proj.display_path}
                  </span>
                )}
                {diffText && <span className="font-mono-num shrink-0">{diffText}</span>}
              </div>
            )}
          </div>
        </div>

        {/* Narrow-width compact metrics right-aligned on Line 1 */}
        <div className="flex shrink-0 items-center gap-3 @[47.5rem]:hidden">
          <span className="font-mono-num text-[length:var(--font-meta)] text-[var(--text-1)]">
            {formatTokens(proj.breakdown.measurable > 0 ? tok : null)}
          </span>
          <span
            className={`font-mono-num text-[length:var(--font-meta)] ${
              costIsEst ? "text-[var(--text-3)]" : "text-[var(--text-1)]"
            }`}
          >
            {costIsEst ? `Est. ${formatUsd(costDisplay)}` : formatUsd(costDisplay)}
          </span>
          <span
            className="font-mono-num text-[length:var(--font-meta)] text-[var(--text-2)]"
            title={exactLast}
          >
            {formatRelative(proj.latest, nowSec)}
          </span>
          <ArrowRight className="h-3.5 w-3.5 text-[var(--text-3)]" aria-hidden="true" />
        </div>
      </div>

      {/* Narrow-width Line 2: Sources + Session count */}
      <div className="flex items-center justify-between gap-2 pl-6 @[47.5rem]:hidden">
        <ProjectSources sources={proj.sources} sourceColors={sourceColors} maxVisible={3} />
        <span className="font-mono-num shrink-0 text-[length:var(--font-meta)] text-[var(--text-3)]">
          {proj.sessions} {proj.sessions === 1 ? "session" : "sessions"}
          {proj.subagents > 0 ? ` · ${proj.subagents} sub` : ""}
        </span>
      </div>

      {/* Wide-width Cols 2..7 */}
      <div className="hidden @[47.5rem]:block @[47.5rem]:pr-2">
        <ProjectSources sources={proj.sources} sourceColors={sourceColors} maxVisible={2} />
      </div>

      <div className="hidden text-right @[47.5rem]:block">
        <div className="font-mono-num text-[length:var(--font-table)] text-[var(--text-1)]">
          {proj.sessions}
        </div>
        {proj.subagents > 0 && (
          <div className="font-mono-num text-[length:var(--font-meta)] text-[var(--text-3)]">
            {proj.subagents} sub
          </div>
        )}
      </div>

      <div className="hidden pl-3 text-right @[47.5rem]:block">
        <div className="flex items-baseline justify-end gap-1.5">
          <span className="font-mono-num text-[length:var(--font-table)] font-medium text-[var(--text-1)]">
            {formatTokens(proj.breakdown.measurable > 0 ? tok : null)}
          </span>
          {proj.breakdown.cache_fraction !== null && (
            <span className="font-mono-num text-[length:var(--font-meta)] text-[var(--text-3)]">
              {formatPercent(proj.breakdown.cache_fraction, 0)}
            </span>
          )}
        </div>
        <div className="mt-1 flex h-1.5 w-full justify-end overflow-hidden rounded-full bg-[var(--bg-raised)]">
          {barWidth > 0 && (
            <div
              className="h-full rounded-full bg-[var(--seg-cache-write)] group-hover:bg-[var(--text-3)]"
              style={{ width: `${barWidth}%` }}
            />
          )}
        </div>
      </div>

      {/* The left padding keeps "Est. $0.123" clear of the cache share in the column before it */}
      <div className="hidden pl-3 text-right font-mono-num text-[length:var(--font-table)] @[47.5rem]:block">
        <span
          className={costIsEst ? "text-[var(--text-3)]" : "text-[var(--text-1)]"}
          title={costIsEst ? "OpenRouter comparison estimate" : undefined}
        >
          {costIsEst ? `Est. ${formatUsd(costDisplay)}` : formatUsd(costDisplay)}
        </span>
      </div>

      <div
        className="hidden text-right font-mono-num text-[length:var(--font-meta)] text-[var(--text-2)] @[47.5rem]:block"
        title={exactLast}
        aria-label={
          exactLast ? `Last active ${formatRelative(proj.latest, nowSec)} (${exactLast})` : undefined
        }
      >
        {formatRelative(proj.latest, nowSec)}
      </div>

      <div className="hidden justify-end text-[var(--text-3)] group-hover:text-[var(--text-1)] @[47.5rem]:flex">
        <ArrowRight className="h-3.5 w-3.5" aria-hidden="true" />
      </div>
    </button>
  );
}

function SummaryCard({
  label,
  value,
  sub,
  accentMint,
}: {
  label: string;
  value: string;
  sub: string;
  accentMint?: boolean;
}) {
  return (
    <div className="rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)] p-3.5">
      <div className="text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
        {label}
      </div>
      <div
        className={`font-mono-num mt-1 text-[length:var(--font-title)] font-semibold ${
          accentMint ? "text-[var(--state-running)]" : "text-[var(--text-1)]"
        }`}
      >
        {value}
      </div>
      <div className="mt-0.5 text-[length:var(--font-meta)] text-[var(--text-3)]">{sub}</div>
    </div>
  );
}
