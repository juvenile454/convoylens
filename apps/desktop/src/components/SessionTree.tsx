import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowDown, ArrowUp, ChevronDown, ChevronRight, Folder, PanelRightOpen } from "lucide-react";
import { type RefObject, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  DEFAULT_SOURCE_COLORS,
  displayTitle,
  formatContext,
  formatDuration,
  formatRelative,
  formatTokens,
} from "../lib/format";
import type { ViewEmptyDecision } from "../lib/emptyState";
import { computeSessionColumns } from "../lib/layout";
import { treeRowHeightPx } from "../lib/scale";
import type { GroupBy, MainView, TreeNode, ViewState } from "../lib/types";
import { ActiveFiltersBar } from "./ActiveFiltersBar";
import { EmptyStatePanel } from "./EmptyStatePanel";
import { PeriodSelector } from "./PeriodSelector";
import { StatusGlyph } from "./StatusGlyph";
import { ViewToolbar } from "./ViewToolbar";

export type SortColumn = "title" | "model" | "latest" | "duration" | "sub" | "tokens" | "context";

export interface TreeJumpRequest {
  iid: string;
  seq: number;
}

/**
 * Counts real, non-context session nodes with live === true and status !== "active"
 * at most once per session ID (never double-counting chains or overlapping with active).
 */
export function countOpenNonActiveSessions(root: TreeNode): number {
  const seen = new Set<string>();
  const stack: TreeNode[] = [root];
  while (stack.length > 0) {
    const n = stack.pop()!;
    if (
      n.kind === "session" &&
      !n.context &&
      n.row &&
      n.row.live === true &&
      n.row.status !== "active"
    ) {
      seen.add(n.row.id);
    }
    for (const c of n.children) stack.push(c);
  }
  return seen.size;
}

/**
 * Formats an honest scope summary for the pinned __running__ group.
 * Uses stats.active and stats.sessions (never stats.active + stats.live which overlap).
 */
export function formatRunningGroupSummary(node: TreeNode): string {
  const active = node.stats.active;
  const openOnly = countOpenNonActiveSessions(node);
  const totalSessions = node.stats.sessions;
  const parts: string[] = [];
  if (active > 0) parts.push(`${active} running`);
  if (openOnly > 0) parts.push(`${openOnly} open`);
  const directRoots = node.children.length;
  if (totalSessions > active + openOnly || totalSessions > directRoots) {
    parts.push(`${totalSessions} ${totalSessions === 1 ? "session" : "sessions"} incl. descendants`);
  } else if (parts.length === 0) {
    parts.push(`${totalSessions} ${totalSessions === 1 ? "session" : "sessions"}`);
  }
  return parts.join(" · ");
}

const ALL_SORT_COLUMNS: { col: SortColumn; label: string }[] = [
  { col: "title", label: "Session" },
  { col: "model", label: "Model" },
  { col: "latest", label: "Last" },
  { col: "duration", label: "Duration" },
  { col: "sub", label: "Sub" },
  { col: "tokens", label: "Tokens" },
  { col: "context", label: "Context" },
];

interface SessionTreeProps {
  tree: TreeNode[];
  nowSec: number;
  view: ViewState;
  emptyDecision?: ViewEmptyDecision;
  activeView?: MainView;
  periodCounts?: Record<string, number>;
  customPeriodRequestSeq?: number;
  filteredCount: number;
  filteredSubagents: number;
  outsidePeriodHits: number;
  sourceColors: Record<string, string>;
  selectedIid: string | null;
  onSelect: (iid: string | null) => void;
  /** Explicit external navigation trigger (Timeline/Inspector jump); never auto-expands on plain refresh. */
  jumpRequest?: TreeJumpRequest | null;
  /** Called once a jump request was applied, so it is not replayed after remounting. */
  onJumpHandled?: () => void;
  /** Optional in-memory expansion state lifted to App so manual collapse survives view switches. */
  openMap?: Record<string, boolean>;
  onOpenMapChange?: React.Dispatch<React.SetStateAction<Record<string, boolean>>>;
  expandedLimits?: Record<string, boolean>;
  onExpandedLimitsChange?: React.Dispatch<React.SetStateAction<Record<string, boolean>>>;
  sort: [SortColumn, boolean];
  onSortChange: (col: SortColumn) => void;
  compact: boolean;
  uiScale?: number;
  mainWidth?: number;
  showTaskLabels: boolean;
  sidebarOpen: boolean;
  onToggleSidebar: () => void;
  filtersTriggerRef?: RefObject<HTMLButtonElement | null>;
  inspectorVisible?: boolean;
  onOpenDetails?: () => void;
  detailsTriggerRef?: RefObject<HTMLButtonElement | null>;
  onUpdateView: (patch: Partial<ViewState>) => void;
  onResetFilters: () => void;
}

interface FlatRow {
  kind: "node" | "more";
  id: string;
  depth: number;
  node?: TreeNode;
  parentIid?: string;
  remaining?: number;
}

const MAX_CHILDREN_DEFAULT = 12;

/**
 * Row badges keep their width until the session title reached its minimum width, then ellipsize.
 * The title carries a huge shrink weight (TITLE_YIELD_FIRST) and the badges the normal weight 1:
 * shrink factors below 1 would make flexbox distribute only that fraction of the overflow.
 */
const TITLE_YIELD_FIRST = { flexShrink: 1_000_000 } as const;
const BADGE_YIELD = { flexShrink: 1 } as const;

function nodeDuration(node: TreeNode, nowSec: number): number {
  const start = node.row?.started_at ?? node.stats.earliest;
  const end =
    node.row?.status === "active" || node.stats.active > 0
      ? nowSec
      : (node.row?.ended_at ?? node.row?.updated_at ?? node.stats.latest);
  if (start === null || start === undefined || end === null || end === undefined) return -1;
  return Math.max(0, end - start);
}

function nodeContextRatio(node: TreeNode): number {
  const tok = node.row?.context_tokens;
  const lim = node.row?.context_limit;
  if (tok === null || tok === undefined) return -1;
  if (lim && lim > 0) return tok / lim;
  return tok / 1_000_000_000;
}

function sortChildren(nodes: TreeNode[], col: SortColumn, desc: boolean, nowSec: number): TreeNode[] {
  const copy = [...nodes];
  copy.sort((a, b) => {
    // Keep pinned running group first always
    if (a.kind === "group" && a.key === "__running__") return -1;
    if (b.kind === "group" && b.key === "__running__") return 1;
    if (a.kind === "group" && b.kind === "group") return 0; // keep canonical source order

    // Keep Unassigned / Scratch project bucket last
    const aUnassigned = a.kind === "project" && a.key === "";
    const bUnassigned = b.kind === "project" && b.key === "";
    if (aUnassigned !== bUnassigned) return aUnassigned ? 1 : -1;

    // Preserve running-first priority across siblings
    const aRunning = a.stats.active > 0 || a.stats.live > 0;
    const bRunning = b.stats.active > 0 || b.stats.live > 0;
    if (aRunning !== bRunning) return aRunning ? -1 : 1;

    let cmp = 0;
    switch (col) {
      case "title": {
        const ta = (a.title ?? a.row?.title ?? a.key).toLowerCase();
        const tb = (b.title ?? b.row?.title ?? b.key).toLowerCase();
        cmp = ta.localeCompare(tb);
        break;
      }
      case "model": {
        const ma = (a.row?.model ?? "").toLowerCase();
        const mb = (b.row?.model ?? "").toLowerCase();
        cmp = ma.localeCompare(mb);
        break;
      }
      case "latest":
        cmp = (a.stats.latest ?? -1) - (b.stats.latest ?? -1);
        break;
      case "duration":
        cmp = nodeDuration(a, nowSec) - nodeDuration(b, nowSec);
        break;
      case "sub":
        cmp = a.stats.subagents - b.stats.subagents;
        break;
      case "tokens":
        cmp = (a.stats.own_tokens ?? -1) - (b.stats.own_tokens ?? -1);
        break;
      case "context":
        cmp = nodeContextRatio(a) - nodeContextRatio(b);
        break;
    }
    if (cmp === 0) return a.iid.localeCompare(b.iid);
    return desc ? -cmp : cmp;
  });
  return copy;
}

export function SessionTree({
  tree,
  nowSec,
  view,
  emptyDecision,
  activeView = "sessions",
  periodCounts = {},
  customPeriodRequestSeq = 0,
  filteredCount,
  filteredSubagents,
  outsidePeriodHits,
  sourceColors,
  selectedIid,
  onSelect,
  jumpRequest = null,
  onJumpHandled,
  openMap: controlledOpenMap,
  onOpenMapChange,
  expandedLimits: controlledExpandedLimits,
  onExpandedLimitsChange,
  sort,
  onSortChange,
  compact,
  uiScale = 1.0,
  mainWidth = 960,
  showTaskLabels,
  sidebarOpen,
  onToggleSidebar,
  filtersTriggerRef,
  inspectorVisible = true,
  onOpenDetails,
  detailsTriggerRef,
  onUpdateView,
  onResetFilters,
}: SessionTreeProps) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const [localOpenMap, setLocalOpenMap] = useState<Record<string, boolean>>({});
  const [localExpandedLimits, setLocalExpandedLimits] = useState<Record<string, boolean>>({});
  const openMap = controlledOpenMap ?? localOpenMap;
  const setOpenMap = onOpenMapChange ?? setLocalOpenMap;
  const expandedLimits = controlledExpandedLimits ?? localExpandedLimits;
  const setExpandedLimits = onExpandedLimitsChange ?? setLocalExpandedLimits;
  const hasSearch = view.search.trim().length > 0;
  const lastHandledJumpSeqRef = useRef(0);
  const pendingScrollIidRef = useRef<string | null>(null);

  const isExpanded = (node: TreeNode): boolean => {
    // Explicit manual toggle ALWAYS wins over refresh, search auto-expand, and view switch
    if (node.iid in openMap) return openMap[node.iid];
    // ONLY the top-level pinned running group opens by default; never expand all subtrees
    if (node.kind === "group" && node.key === "__running__") return true;
    if (hasSearch) {
      return node.kind === "group" || node.kind === "project" || node.kind === "profile";
    }
    return false;
  };

  // Expand ancestor path AND child limits ONLY on explicit external jump navigation (not on plain tree refresh)
  useEffect(() => {
    if (!jumpRequest || jumpRequest.seq <= lastHandledJumpSeqRef.current) return;
    lastHandledJumpSeqRef.current = jumpRequest.seq;
    const targetIid = jumpRequest.iid;
    const path: string[] = [];
    const findPath = (nodes: TreeNode[]): boolean => {
      for (const n of nodes) {
        if (n.iid === targetIid) return true;
        if (n.children.length > 0) {
          path.push(n.iid);
          if (findPath(n.children)) return true;
          path.pop();
        }
      }
      return false;
    };
    if (findPath(tree) && path.length > 0) {
      setOpenMap((prev) => {
        const next = { ...prev };
        for (const id of path) next[id] = true;
        return next;
      });
      setExpandedLimits((prev) => {
        const next = { ...prev };
        for (const id of path) next[id] = true;
        return next;
      });
    }
    pendingScrollIidRef.current = targetIid;
    onJumpHandled?.();
  }, [jumpRequest, tree, setOpenMap, setExpandedLimits, onJumpHandled]);

  const toggleOpen = (iid: string, current: boolean) => {
    setOpenMap((prev) => ({ ...prev, [iid]: !current }));
  };

  const [sortCol, sortDesc] = sort;
  const sortNowSec = sortCol === "duration" ? nowSec : 0;

  const flatRows = useMemo<FlatRow[]>(() => {
    const rows: FlatRow[] = [];
    const visit = (nodes: TreeNode[], depth: number, sortHere: boolean, parentIid?: string) => {
      const ordered = sortHere ? sortChildren(nodes, sortCol, sortDesc, sortNowSec) : nodes;
      for (const node of ordered) {
        rows.push({ kind: "node", id: node.iid, depth, node, parentIid });
        if (node.children.length > 0 && isExpanded(node)) {
          const isFolder = node.kind === "group" || node.kind === "project" || node.kind === "profile";
          const limit =
            isFolder || expandedLimits[node.iid] ? node.children.length : MAX_CHILDREN_DEFAULT;
          const childSort = node.kind !== "chain" && node.kind !== "session";
          const allChildren = childSort
            ? sortChildren(node.children, sortCol, sortDesc, sortNowSec)
            : node.children;
          visit(allChildren.slice(0, limit), depth + 1, false, node.iid);
          if (allChildren.length > limit) {
            rows.push({
              kind: "more",
              id: `more:${node.iid}`,
              depth: depth + 1,
              parentIid: node.iid,
              remaining: allChildren.length - limit,
            });
          }
        }
      }
    };
    visit(tree, 0, true);
    return rows;
  }, [tree, openMap, expandedLimits, hasSearch, sortCol, sortDesc, sortNowSec]);

  const colLayout = useMemo(
    () => computeSessionColumns(mainWidth, uiScale),
    [mainWidth, uiScale],
  );
  const visibleColSet = useMemo(
    () => new Set(colLayout.columns.map((c) => c.id)),
    [colLayout.columns],
  );

  const rowHeight = treeRowHeightPx(compact, uiScale);
  // The sticky column header lives inside the scroll element above the rows: it offsets the list
  // (scrollMargin) and covers the top of the viewport (scrollPaddingStart). Without both, jumps and
  // keyboard navigation can scroll a row under the header or just below the visible area.
  const headerRef = useRef<HTMLDivElement>(null);
  const [headerHeight, setHeaderHeight] = useState(0);
  useLayoutEffect(() => {
    const el = headerRef.current;
    if (!el) return;
    const sync = () => setHeaderHeight(el.offsetHeight);
    sync();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(sync);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  const virtualizer = useVirtualizer({
    count: flatRows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => rowHeight,
    getItemKey: (index) => flatRows[index]?.id ?? index,
    overscan: 16,
    scrollMargin: headerHeight,
    scrollPaddingStart: headerHeight,
  });

  useEffect(() => {
    virtualizer.measure();
  }, [rowHeight, virtualizer]);

  // After an external jump expanded the ancestor path, bring the target row into view once.
  useEffect(() => {
    const target = pendingScrollIidRef.current;
    if (!target) return;
    const idx = flatRows.findIndex((r) => r.kind === "node" && r.node?.iid === target);
    if (idx < 0) return;
    pendingScrollIidRef.current = null;
    virtualizer.scrollToIndex(idx, { align: "auto" });
  }, [flatRows, virtualizer, jumpRequest]);

  const hasActiveFilters =
    view.source !== "all" ||
    view.project !== null ||
    view.channel !== null ||
    view.model !== null ||
    view.search.trim().length > 0 ||
    view.period !== "all";

  const handleTreeKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (flatRows.length === 0) return;
    const target = e.target as HTMLElement | null;
    if (target && target !== e.currentTarget && target.tagName === "BUTTON") {
      return;
    }

    const currentIdx = selectedIid
      ? flatRows.findIndex((r) => r.kind === "node" && r.node?.iid === selectedIid)
      : -1;

    const findNodeIndex = (start: number, step: 1 | -1): number => {
      for (let i = start; i >= 0 && i < flatRows.length; i += step) {
        if (flatRows[i].kind === "node" && flatRows[i].node) return i;
      }
      return -1;
    };

    const selectAt = (idx: number) => {
      const row = flatRows[idx];
      if (!row || row.kind !== "node" || !row.node) return;
      onSelect(row.node.iid);
      virtualizer.scrollToIndex(idx, { align: "auto" });
    };

    if (e.key === "ArrowDown") {
      e.preventDefault();
      const next = findNodeIndex(currentIdx < 0 ? 0 : currentIdx + 1, 1);
      if (next >= 0) selectAt(next);
      return;
    }

    if (e.key === "ArrowUp") {
      e.preventDefault();
      const prev = findNodeIndex(currentIdx < 0 ? flatRows.length - 1 : currentIdx - 1, -1);
      if (prev >= 0) selectAt(prev);
      return;
    }

    if (e.key === "Home") {
      e.preventDefault();
      const first = findNodeIndex(0, 1);
      if (first >= 0) selectAt(first);
      return;
    }

    if (e.key === "End") {
      e.preventDefault();
      const last = findNodeIndex(flatRows.length - 1, -1);
      if (last >= 0) selectAt(last);
      return;
    }

    if (currentIdx < 0) return;
    const currentRow = flatRows[currentIdx];
    const currentNode = currentRow.node;
    if (!currentNode) return;
    const hasChildren = currentNode.children.length > 0;
    const expanded = hasChildren && isExpanded(currentNode);

    if (e.key === "ArrowRight") {
      e.preventDefault();
      if (hasChildren && !expanded) {
        toggleOpen(currentNode.iid, false);
      } else if (hasChildren && expanded) {
        const nextChild = findNodeIndex(currentIdx + 1, 1);
        if (nextChild >= 0 && flatRows[nextChild].parentIid === currentNode.iid) {
          selectAt(nextChild);
        }
      }
      return;
    }

    if (e.key === "ArrowLeft") {
      e.preventDefault();
      if (hasChildren && expanded) {
        toggleOpen(currentNode.iid, true);
      } else if (currentRow.parentIid) {
        const parentIdx = flatRows.findIndex(
          (r) => r.kind === "node" && r.node?.iid === currentRow.parentIid,
        );
        if (parentIdx >= 0) selectAt(parentIdx);
      }
      return;
    }

    if (e.key === "Enter") {
      e.preventDefault();
      if (hasChildren) {
        toggleOpen(currentNode.iid, expanded);
      } else {
        onOpenDetails?.();
      }
      return;
    }

    if (e.key === " ") {
      if (hasChildren) {
        e.preventDefault();
        toggleOpen(currentNode.iid, expanded);
      }
    }
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-[var(--bg-app)]">
      {/* Shared View Toolbar */}
      <ViewToolbar
        ariaLabel="Sessions toolbar"
        periodSlot={
          <div className="flex items-center gap-2">
            <PeriodSelector
              view={view}
              activeView={activeView}
              periodCounts={periodCounts}
              onUpdateView={onUpdateView}
              customRequestSeq={customPeriodRequestSeq}
              compact={compact}
            />
            <span className="font-mono-num whitespace-nowrap text-[length:var(--font-meta)] text-[var(--text-3)]">
              {filteredCount} {filteredCount === 1 ? "session" : "sessions"}
              {filteredSubagents > 0
                ? ` · ${filteredSubagents} ${filteredSubagents === 1 ? "subagent" : "subagents"}`
                : ""}
            </span>
          </div>
        }
        filtersSlot={
          <ActiveFiltersBar
            view={view}
            sidebarOpen={sidebarOpen}
            onToggleSidebar={onToggleSidebar}
            filtersTriggerRef={filtersTriggerRef}
            maxVisibleChips={mainWidth < 760 ? 2 : 3}
            onUpdateView={onUpdateView}
            onResetFilters={onResetFilters}
          />
        }
        controlsSlot={
          <div className="flex shrink-0 flex-wrap items-center gap-2">
            {/* Hidden-column accessible sort control so all 7 columns remain sortable */}
            {colLayout.hiddenColumns.length > 0 && (
              <div className="flex items-center gap-1">
                <label
                  htmlFor="sessions-sort-select"
                  className="text-[length:var(--font-meta)] text-[var(--text-3)]"
                >
                  Sort
                </label>
                <select
                  id="sessions-sort-select"
                  aria-label="Sort sessions by"
                  value={sortCol}
                  onChange={(e) => onSortChange(e.target.value as SortColumn)}
                  className="min-h-[26px] rounded border border-[var(--border-control)] bg-[var(--bg-raised)] px-1.5 text-[length:var(--font-meta)] text-[var(--text-1)]"
                >
                  {ALL_SORT_COLUMNS.map((c) => (
                    <option key={c.col} value={c.col}>
                      {c.label}
                    </option>
                  ))}
                </select>
                <button
                  type="button"
                  onClick={() => onSortChange(sortCol)}
                  aria-label={`Sort direction: ${sortDesc ? "descending" : "ascending"}`}
                  title={sortDesc ? "Sorted descending — click to invert" : "Sorted ascending — click to invert"}
                  className="flex h-[26px] w-[26px] items-center justify-center rounded border border-[var(--border-control)] bg-[var(--bg-raised)] text-[var(--text-1)] hover:bg-[var(--bg-hover)]"
                >
                  {sortDesc ? (
                    <ArrowDown className="h-3.5 w-3.5" aria-hidden="true" />
                  ) : (
                    <ArrowUp className="h-3.5 w-3.5" aria-hidden="true" />
                  )}
                </button>
              </div>
            )}

            <div className="flex shrink-0 items-center gap-1.5">
              <span className="text-[length:var(--font-meta)] text-[var(--text-3)]">Group</span>
              <div className="flex overflow-hidden rounded border border-[var(--border-control)] bg-[var(--bg-app)]">
                {(
                  [
                    ["source", "Source"],
                    ["project", "Project"],
                    ["none", "Ungrouped"],
                  ] as [GroupBy, string][]
                ).map(([mode, label]) => (
                  <button
                    key={mode}
                    type="button"
                    onClick={() => onUpdateView({ group_by: mode })}
                    aria-pressed={view.group_by === mode}
                    className={`min-h-[26px] px-2 py-0.5 text-[length:var(--font-meta)] transition-colors ${
                      view.group_by === mode
                        ? "bg-[var(--bg-selected)] font-medium text-[var(--text-1)]"
                        : "text-[var(--text-3)] hover:bg-[var(--bg-raised)] hover:text-[var(--text-1)]"
                    }`}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </div>
          </div>
        }
        detailsSlot={
          !inspectorVisible && onOpenDetails ? (
            <button
              ref={detailsTriggerRef}
              type="button"
              onClick={onOpenDetails}
              className="flex min-h-[28px] items-center gap-1.5 rounded border border-[var(--border-control)] bg-[var(--bg-raised)] px-2.5 text-[length:var(--font-meta)] font-medium text-[var(--text-1)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-hover)]"
            >
              <PanelRightOpen className="h-3.5 w-3.5 text-[var(--text-3)]" aria-hidden="true" />
              <span>{selectedIid ? "Open details" : "View summary"}</span>
            </button>
          ) : undefined
        }
      />

      {/* Additional outside-period matches banner ONLY when current view already has matches */}
      {outsidePeriodHits > 0 && filteredCount > 0 && view.period !== "all" && (
        <div className="flex items-center justify-between border-b border-[var(--border-subtle)] bg-[var(--bg-raised)] px-3 py-1.5 text-[length:var(--font-meta)] text-[var(--text-2)]">
          <span>
            {outsidePeriodHits} additional {outsidePeriodHits === 1 ? "match" : "matches"} outside
            the selected period.
          </span>
          <button
            type="button"
            onClick={() => onUpdateView({ period: "all" })}
            className="min-h-[24px] font-medium text-[var(--text-1)] underline hover:text-[var(--state-running)]"
          >
            Show all time
          </button>
        </div>
      )}

      {/* Responsive table container: sticky header & virtualized rows share exact scroll width (0px scrollbar offset) */}
      <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
        <div
          ref={scrollRef}
          role="treegrid"
          aria-label="Sessions"
          tabIndex={0}
          onKeyDown={handleTreeKeyDown}
          className="focus-ring-inset min-h-0 flex-1 overflow-y-auto"
          onClick={(e) => {
            if (e.target === e.currentTarget) onSelect(null);
          }}
        >
          {/* Sticky Column Header inside same scroll container so header & rows never drift when scrollbar appears */}
          <div
            ref={headerRef}
            role="row"
            style={{ gridTemplateColumns: colLayout.gridTemplateColumns }}
            className="sticky top-0 z-10 grid min-h-[28px] items-center border-b border-[var(--border-subtle)] bg-[var(--bg-panel)] px-2 text-[length:var(--font-meta)] font-medium text-[var(--text-3)] select-none"
          >
            {colLayout.columns.map((c) => {
              const active = sortCol === c.id;
              return (
                <button
                  key={c.id}
                  type="button"
                  onClick={() => onSortChange(c.id)}
                  aria-sort={active ? (sortDesc ? "descending" : "ascending") : "none"}
                  className={`flex min-h-[24px] items-center gap-1 px-1.5 hover:text-[var(--text-1)] ${
                    c.align === "right" ? "justify-end" : "justify-start"
                  } ${active ? "text-[var(--text-1)]" : ""}`}
                >
                  <span>{c.label}</span>
                  {active &&
                    (sortDesc ? (
                      <ArrowDown className="h-3 w-3 shrink-0" aria-hidden="true" />
                    ) : (
                      <ArrowUp className="h-3 w-3 shrink-0" aria-hidden="true" />
                    ))}
                </button>
              );
            })}
          </div>

          {flatRows.length === 0 ? (
            <EmptyStatePanel
              decision={
                emptyDecision &&
                (emptyDecision.kind === "outside-period" || emptyDecision.kind === "no-matches")
                  ? emptyDecision
                  : {
                      kind: outsidePeriodHits > 0 ? "outside-period" : "no-matches",
                      title:
                        outsidePeriodHits > 0
                          ? "No sessions in the selected period"
                          : "No sessions match the current filters",
                      detail:
                        outsidePeriodHits > 0
                          ? `${outsidePeriodHits} ${outsidePeriodHits === 1 ? "match exists" : "matches exist"} outside the current time window.`
                          : hasActiveFilters
                            ? "Clear active filters or broaden the time window to see matching sessions."
                            : "No sessions match the current selection.",
                      outsidePeriodHits,
                      hasAttributeFilters: hasActiveFilters,
                      canExpandToAllTime:
                        view.period !== "all" &&
                        (outsidePeriodHits > 0 || (periodCounts?.all ?? 0) > 0),
                      staleError: null,
                    }
              }
              onShowAllTime={() => onUpdateView({ period: "all" })}
              onClearFilters={onResetFilters}
            />
          ) : (
              <div
                style={{ height: `${virtualizer.getTotalSize()}px`, position: "relative", width: "100%" }}
              >
                {virtualizer.getVirtualItems().map((vRow) => {
                  const item = flatRows[vRow.index];
                  if (item.kind === "more" && item.parentIid) {
                    return (
                      <div
                        key={item.id}
                        role="row"
                        style={{
                          position: "absolute",
                          top: 0,
                          left: 0,
                          width: "100%",
                          height: `${vRow.size}px`,
                          transform: `translateY(${vRow.start - headerHeight}px)`,
                          paddingLeft: `${item.depth * 16 + 26}px`,
                        }}
                        className="flex items-center text-[length:var(--font-meta)] text-[var(--text-3)]"
                      >
                        <button
                          type="button"
                          onClick={() =>
                            setExpandedLimits((prev) => ({ ...prev, [item.parentIid!]: true }))
                          }
                          className="min-h-[24px] hover:text-[var(--text-1)] hover:underline"
                        >
                          Show {item.remaining} more…
                        </button>
                      </div>
                    );
                  }

                  const node = item.node!;
                  const selected = selectedIid === node.iid;
                  const hasChildren = node.children.length > 0;
                  const open = hasChildren && isExpanded(node);
                  const isRunningGroup = node.kind === "group" && node.key === "__running__";
                  const isFolder =
                    node.kind === "group" || node.kind === "project" || node.kind === "profile";
                  const srcName = node.row?.source ?? (node.kind === "group" ? node.key : undefined);
                  const srcColor = srcName
                    ? (sourceColors[srcName] ?? DEFAULT_SOURCE_COLORS[srcName] ?? "#8e9db2")
                    : undefined;

                  const endTs =
                    node.row?.status === "active" || node.stats.active > 0
                      ? nowSec
                      : (node.row?.ended_at ?? node.row?.updated_at ?? node.stats.latest);
                  const startTs = node.row?.started_at ?? node.stats.earliest;
                  const ctxInfo = formatContext(node.row?.context_tokens, node.row?.context_limit);

                  let primaryLabel: string;
                  if (isRunningGroup) {
                    primaryLabel = "RUNNING & OPEN";
                  } else if (node.kind === "group") {
                    primaryLabel = node.key.toUpperCase();
                  } else if (node.kind === "project") {
                    primaryLabel = node.key || "Unassigned / Scratch";
                  } else if (node.kind === "profile") {
                    primaryLabel = node.key;
                  } else if (node.kind === "bundle") {
                    primaryLabel = `Cron · ${node.children.length} runs`;
                  } else if (node.kind === "chain") {
                    primaryLabel =
                      node.title ??
                      displayTitle(
                        node.row?.title,
                        node.row?.agent_name,
                        node.row?.task_label,
                        node.key,
                        { showTaskLabels },
                      );
                  } else {
                    const base = displayTitle(
                      node.row?.title,
                      node.row?.agent_name,
                      node.row?.task_label,
                      node.key,
                      { showTaskLabels },
                    );
                    primaryLabel = node.segment
                      ? `Segment ${node.segment[0]}/${node.segment[1]} · ${base}`
                      : base;
                  }

                  const tokensTitle =
                    node.stats.own_tokens === null && node.row?.total_tokens_reported
                      ? "Reported total tokens from local DB (no input/output breakdown)"
                      : node.stats.subtree_tokens !== null &&
                          node.stats.subtree_tokens !== node.stats.own_tokens
                        ? `Own: ${formatTokens(node.stats.own_tokens)} · Subtree: ${formatTokens(node.stats.subtree_tokens)}`
                        : undefined;

                  const ownIsActive = node.row?.status === "active";
                  // stats.active includes the node itself only for counted session nodes; context
                  // ancestors (shown for hierarchy only) and chains are not counted by the backend.
                  const ownCounted = node.kind === "session" && !node.context && ownIsActive;
                  const descendantActive = !isFolder
                    ? Math.max(0, node.stats.active - (ownCounted ? 1 : 0))
                    : 0;
                  const showActiveChildBadge = descendantActive > 0 && (!open || !ownIsActive);
                  const hasRowBadges =
                    showActiveChildBadge ||
                    node.context ||
                    node.kind === "chain" ||
                    node.orphan ||
                    (node.kind === "session" && node.row?.relation === "fork");
                  const visualDepth = Math.min(item.depth, 6);

                  return (
                    <div
                      key={item.id}
                      role="row"
                      aria-level={item.depth + 1}
                      aria-selected={selected}
                      aria-expanded={hasChildren ? open : undefined}
                      onClick={() => {
                        onSelect(node.iid);
                        scrollRef.current?.focus({ preventScroll: true });
                      }}
                      onDoubleClick={() => hasChildren && toggleOpen(node.iid, open)}
                      style={{
                        position: "absolute",
                        top: 0,
                        left: 0,
                        width: "100%",
                        height: `${vRow.size}px`,
                        transform: `translateY(${vRow.start - headerHeight}px)`,
                        gridTemplateColumns: colLayout.gridTemplateColumns,
                        borderLeft:
                          !isFolder && srcColor ? `3px solid ${srcColor}` : "3px solid transparent",
                      }}
                      className={`grid cursor-pointer items-center border-b border-[var(--border-subtle)]/50 px-2 text-[length:var(--font-table)] select-none ${
                        selected
                          ? "bg-[var(--bg-selected)] text-[var(--text-1)]"
                          : isFolder
                            ? "bg-[var(--bg-panel)]/85 hover:bg-[var(--bg-raised)]"
                            : "hover:bg-[var(--bg-hover)]"
                      }`}
                    >
                      {/* Session / Tree cell with bounded visual depth and subtle tree guide lines.
                          Folder rows have no model, so their label/summary spans the Model cell too. */}
                      <div
                        className="relative flex min-w-0 items-center gap-1.5 overflow-hidden pr-2"
                        style={{
                          paddingLeft: `${visualDepth * 16}px`,
                          gridColumn: isFolder && visibleColSet.has("model") ? "span 2" : undefined,
                        }}
                      >
                        {visualDepth > 0 &&
                          Array.from({ length: visualDepth }, (_, lvl) => (
                            <span
                              key={lvl}
                              aria-hidden="true"
                              className="pointer-events-none absolute bottom-0 top-0 w-[1px] bg-[var(--border-subtle)]"
                              style={{ left: `${lvl * 16 + 11}px` }}
                            />
                          ))}

                        {hasChildren ? (
                          <button
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation();
                              toggleOpen(node.iid, open);
                            }}
                            className="flex h-6 min-h-[24px] w-6 min-w-[24px] shrink-0 items-center justify-center rounded text-[var(--text-3)] hover:bg-[var(--bg-selected)] hover:text-[var(--text-1)]"
                            aria-label={open ? "Collapse" : "Expand"}
                          >
                            {open ? (
                              <ChevronDown className="h-3.5 w-3.5" aria-hidden="true" />
                            ) : (
                              <ChevronRight className="h-3.5 w-3.5" aria-hidden="true" />
                            )}
                          </button>
                        ) : (
                          <span className="inline-block w-6 shrink-0" />
                        )}

                        {/* Folder indicator or OWN Status Glyph (never misrepresents ended parent as active) */}
                        {isRunningGroup ? (
                          <span className="h-2 w-2 shrink-0 rounded-full bg-[var(--state-running)]" />
                        ) : node.kind === "group" && srcColor ? (
                          <span
                            className="h-2.5 w-2.5 shrink-0 rounded-[2px]"
                            style={{ backgroundColor: srcColor }}
                          />
                        ) : node.kind === "project" ? (
                          <Folder
                            className={`h-3.5 w-3.5 shrink-0 ${
                              node.stats.active > 0 || node.stats.live > 0
                                ? "text-[var(--state-running)]"
                                : "text-[var(--text-3)]"
                            }`}
                          />
                        ) : node.kind === "bundle" ? (
                          <StatusGlyph status="idle" bundle />
                        ) : !isFolder && node.row ? (
                          <StatusGlyph status={node.row.status} live={node.row.live} />
                        ) : null}

                        {/* Title (folders never shrink to 'RU…' before their secondary summary shrinks) */}
                        <span
                          title={primaryLabel}
                          style={!isFolder && hasRowBadges ? TITLE_YIELD_FIRST : undefined}
                          className={`${
                            isFolder
                              ? "shrink-0 whitespace-nowrap"
                              : hasRowBadges
                                ? "min-w-[4.5rem] truncate"
                                : "truncate"
                          } ${
                            isRunningGroup
                              ? "text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--state-running)]"
                              : node.kind === "project"
                                ? `text-[length:var(--font-table)] font-semibold ${node.key ? "text-[var(--text-1)]" : "italic text-[var(--text-3)]"}`
                                : isFolder
                                  ? "text-[length:var(--font-meta)] font-semibold tracking-wide text-[var(--text-2)]"
                                  : node.context
                                    ? "italic text-[var(--text-3)]"
                                    : node.kind === "chain"
                                      ? "font-medium text-[var(--text-1)]"
                                      : "text-[var(--text-1)]"
                          }`}
                        >
                          {primaryLabel}
                        </span>

                        {/* Contributing source color dots on project folders */}
                        {node.kind === "project" && (
                          <span className="flex shrink-0 items-center gap-1 pl-1">
                            {Array.from(
                              new Set(
                                node.children
                                  .map((c) => c.row?.source)
                                  .filter((s): s is string => Boolean(s)),
                              ),
                            )
                              .slice(0, 6)
                              .map((s) => (
                                <span
                                  key={s}
                                  title={s}
                                  className="h-2 w-2 rounded-[2px]"
                                  style={{
                                    backgroundColor:
                                      sourceColors[s] ?? DEFAULT_SOURCE_COLORS[s] ?? "#8e9db2",
                                  }}
                                />
                              ))}
                          </span>
                        )}

                        {/* Honest group & relation badges */}
                        {isRunningGroup && (
                          <span
                            title={formatRunningGroupSummary(node)}
                            className="font-mono-num min-w-0 truncate text-[length:var(--font-meta)] text-[var(--text-3)]"
                          >
                            {formatRunningGroupSummary(node)}
                          </span>
                        )}
                        {isFolder && !isRunningGroup && (
                          <span className="font-mono-num min-w-0 truncate text-[length:var(--font-meta)] text-[var(--text-3)]">
                            {node.stats.sessions} {node.stats.sessions === 1 ? "session" : "sessions"}
                          </span>
                        )}
                        {/* Row badges yield space (with ellipsis) only after the title reached its minimum width */}
                        {showActiveChildBadge && (
                          <span
                            title={`${descendantActive} active ${descendantActive === 1 ? "child" : "children"} inside this subtree`}
                            aria-label={`${descendantActive} active ${descendantActive === 1 ? "child" : "children"}`}
                            style={BADGE_YIELD}
                            className="font-mono-num min-w-0 truncate rounded bg-[var(--state-running-bg)] px-1.5 py-0.5 text-[length:var(--font-meta)] font-medium text-[var(--state-running)]"
                          >
                            {descendantActive} active
                          </span>
                        )}
                        {node.context && (
                          <span
                            title="Ancestor shown for hierarchy context; excluded from filtered match count"
                            style={BADGE_YIELD}
                            className="min-w-0 truncate rounded border border-[var(--border-subtle)] bg-[var(--bg-raised)] px-1.5 py-0.5 text-[length:var(--font-meta)] text-[var(--text-3)]"
                          >
                            context
                          </span>
                        )}
                        {node.kind === "chain" && (
                          <span
                            style={BADGE_YIELD}
                            className="min-w-0 truncate rounded bg-[var(--bg-raised)] px-1.5 py-0.5 text-[length:var(--font-meta)] text-[var(--text-2)]"
                          >
                            {node.children.length} segs
                          </span>
                        )}
                        {node.kind === "session" && node.row?.relation === "fork" && (
                          <span
                            style={BADGE_YIELD}
                            className="min-w-0 truncate rounded bg-[var(--bg-raised)] px-1 text-[length:var(--font-meta)] text-[var(--text-3)]"
                          >
                            fork
                          </span>
                        )}
                        {node.orphan && (
                          <span
                            style={BADGE_YIELD}
                            className="min-w-0 truncate rounded bg-[var(--state-warn-bg)] px-1 text-[length:var(--font-meta)] text-[var(--state-warn)]"
                          >
                            orphan
                          </span>
                        )}
                        {showTaskLabels &&
                          node.kind === "session" &&
                          node.row?.relation === "subagent" &&
                          node.row.task_label &&
                          node.row.task_label !== primaryLabel && (
                            <span className="truncate text-[length:var(--font-meta)] text-[var(--text-3)]">
                              · {node.row.task_label}
                            </span>
                          )}
                      </div>

                      {/* Model (folder rows already span this cell with their summary) */}
                      {visibleColSet.has("model") && !isFolder && (
                        <div className="truncate px-1.5 font-mono-num text-[length:var(--font-meta)] text-[var(--text-3)]">
                          {node.row?.model ?? "—"}
                        </div>
                      )}

                      {/* Last updated */}
                      <div className="px-1.5 text-right font-mono-num text-[length:var(--font-meta)] text-[var(--text-2)]">
                        {formatRelative(node.stats.latest, nowSec)}
                      </div>

                      {/* Duration */}
                      {visibleColSet.has("duration") && (
                        <div className="px-1.5 text-right font-mono-num text-[length:var(--font-meta)] text-[var(--text-3)]">
                          {!isFolder ? formatDuration(startTs, endTs) : ""}
                        </div>
                      )}

                      {/* Subagents */}
                      {visibleColSet.has("sub") && (
                        <div className="px-1.5 text-right font-mono-num text-[length:var(--font-meta)]">
                          {node.stats.subagents > 0 ? (
                            <span
                              className={
                                node.stats.subagents_running > 0
                                  ? "text-[var(--state-running)]"
                                  : "text-[var(--text-2)]"
                              }
                            >
                              {node.stats.subagents}
                            </span>
                          ) : (
                            ""
                          )}
                        </div>
                      )}

                      {/* Own Tokens */}
                      <div
                        className="px-1.5 text-right font-mono-num text-[length:var(--font-table)]"
                        title={tokensTitle}
                      >
                        {node.stats.own_tokens !== null ? (
                          <span className="text-[var(--text-1)]">{formatTokens(node.stats.own_tokens)}</span>
                        ) : node.row?.total_tokens_reported ? (
                          <span className="text-[var(--text-3)]">
                            ~{formatTokens(node.row.total_tokens_reported)}
                          </span>
                        ) : (
                          <span className="text-[var(--text-3)]">—</span>
                        )}
                      </div>

                      {/* Context (80% warn / 95% error with explicit text/symbol signal) */}
                      <div
                        className="flex items-center justify-end gap-1.5 px-1.5"
                        title={
                          !isFolder && ctxInfo.label !== "—" && node.row
                            ? `Context: ${formatTokens(node.row.context_tokens)}${
                                node.row.context_limit
                                  ? ` / ${formatTokens(node.row.context_limit)}`
                                  : ""
                              }${
                                ctxInfo.severity === "error"
                                  ? " (critical >=95%)"
                                  : ctxInfo.severity === "warn"
                                    ? " (high >=80%)"
                                    : ""
                              }`
                            : undefined
                        }
                      >
                        {!isFolder && ctxInfo.ratio !== null && (
                          <div className="h-1.5 w-8 shrink-0 overflow-hidden rounded-full bg-[var(--bg-raised)]">
                            <div
                              className="h-full rounded-full"
                              style={{
                                width: `${Math.max(4, Math.round(ctxInfo.ratio * 100))}%`,
                                backgroundColor:
                                  ctxInfo.severity === "error"
                                    ? "var(--state-error)"
                                    : ctxInfo.severity === "warn"
                                      ? "var(--state-warn)"
                                      : "#6b7d96",
                              }}
                            />
                          </div>
                        )}
                        <span
                          aria-label={
                            !isFolder && ctxInfo.severity !== "normal"
                              ? `Context ${ctxInfo.label} (${ctxInfo.severity === "error" ? "critical" : "high"})`
                              : undefined
                          }
                          className={`font-mono-num whitespace-nowrap text-[length:var(--font-meta)] ${
                            ctxInfo.severity === "error"
                              ? "font-semibold text-[var(--state-error)]"
                              : ctxInfo.severity === "warn"
                                ? "font-semibold text-[var(--state-warn)]"
                                : "text-[var(--text-3)]"
                          }`}
                        >
                          {!isFolder ? (
                            <>
                              {ctxInfo.severity === "error"
                                ? "!! "
                                : ctxInfo.severity === "warn"
                                  ? "! "
                                  : ""}
                              {ctxInfo.label}
                            </>
                          ) : (
                            ""
                          )}
                        </span>
                      </div>
                    </div>
                  );
                })}
              </div>
            )}
        </div>
      </div>
    </div>
  );
}
