import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { ChevronRight, Copy, ExternalLink, FolderOpen, MoreHorizontal, X } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { isTauri } from "../lib/api";
import { coveredWrapperIds } from "../lib/accounting";
import {
  DEFAULT_SOURCE_COLORS,
  displayTitle,
  formatBurnRate,
  formatContext,
  formatDateTime,
  formatDuration,
  formatExact,
  formatPercent,
  formatRelative,
  formatTokens,
  formatUsd,
} from "../lib/format";
import type { ResolvedLink, Session, TreeNode, ViewPayload } from "../lib/types";
import { StatusGlyph } from "./StatusGlyph";

type InspectorTab = "overview" | "tokens" | "children" | "evidence";

const TAB_ORDER: InspectorTab[] = ["overview", "tokens", "children", "evidence"];

interface InspectorProps {
  node: TreeNode | null;
  /** Set when a previously selected ID is no longer present in the filtered tree. */
  missingSelectionNotice?: string | null;
  onDismissMissingSelection?: () => void;
  payload: ViewPayload;
  nowSec: number;
  widthPx?: number;
  inDrawer?: boolean;
  showTaskLabels?: boolean;
  onClose: () => void;
  onSelectIid: (iid: string) => void;
  onNotify: (msg: string) => void;
}

interface AggregateStats {
  fresh: number;
  unclassifiedInput: number;
  cacheRead: number;
  cacheWrite: number;
  output: number;
  input: number;
  total: number;
  measurable: number;
  cacheMeasurable: number;
  cacheFrac: number | null;
  costUsd: number | null;
  costRows: number;
  estUsd: number | null;
  linesAdded: number | null;
  linesRemoved: number | null;
  /** Members counted in the sums (members without covered wrappers). */
  counted: number;
  /** Covered wrappers: visible members whose tokens/costs count via their wrapped session. */
  coveredWrappers: number;
  sourceRanked: [string, SourceShare][];
  modelRanked: [string, number][];
  largest: Session[];
  sampleCwd: string | null;
}

interface SourceShare {
  tokens: number;
  measurable: number;
  sessions: number;
  /** Sessions of this source counted via their wrapped session (wrapper-covered-once rule). */
  covered: number;
}

export interface ChildrenTabMeta {
  tabLabel: string;
  heading: string;
  subHeading: string | null;
  isMixed: boolean;
}

/**
 * Computes explicit, non-contradictory labels for the Children tab based on
 * the selected node kind and direct children relations.
 */
export function classifyChildrenTab(node: TreeNode): ChildrenTabMeta {
  const directCount = node.children.length;

  if (node.kind === "chain") {
    return {
      tabLabel: "Segments",
      heading: `Segments (${directCount})`,
      subHeading:
        node.stats.subagents > 0
          ? `${node.stats.subagents} ${node.stats.subagents === 1 ? "subagent" : "subagents"} in subtree`
          : null,
      isMixed: false,
    };
  }

  if (node.kind === "bundle") {
    return {
      tabLabel: "Runs",
      heading: `Runs (${directCount})`,
      subHeading: null,
      isMixed: false,
    };
  }

  if (node.row === null) {
    const allRoots =
      directCount > 0 &&
      node.children.every((c) => c.kind === "session" || c.kind === "chain");
    const heading = allRoots
      ? `Root sessions (${directCount})`
      : `Top-level entries (${directCount})`;
    const subHeading =
      node.stats.sessions > directCount
        ? `${node.stats.sessions} ${node.stats.sessions === 1 ? "session" : "sessions"} incl. descendants`
        : null;
    return {
      tabLabel: allRoots ? "Sessions" : "Entries",
      heading,
      subHeading,
      isMixed: !allRoots,
    };
  }

  // Regular session node: inspect direct child kinds & relations
  const allSubagents =
    directCount === 0 ||
    node.children.every(
      (c) => !c.context && c.kind === "session" && c.row?.relation === "subagent",
    );

  if (allSubagents) {
    return {
      tabLabel: "Subagents",
      heading: `Direct (${directCount})`,
      subHeading:
        node.stats.subagents > directCount
          ? `${node.stats.subagents} subagents total`
          : null,
      isMixed: false,
    };
  }

  return {
    tabLabel: "Children",
    heading: `Direct entries (${directCount})`,
    subHeading:
      node.stats.subagents > 0
        ? `${node.stats.subagents} ${node.stats.subagents === 1 ? "subagent" : "subagents"} total`
        : null,
    isMixed: true,
  };
}

function childRelationBadge(child: TreeNode): string | null {
  if (child.context) return "context";
  if (child.kind === "chain") return `chain · ${child.children.length} segs`;
  if (child.kind === "bundle") return `cron · ${child.children.length} runs`;
  if (child.kind === "project") return "project";
  if (child.kind === "group") return "group";
  if (child.kind === "profile") return "profile";
  if (child.segment) return `seg ${child.segment[0]}/${child.segment[1]}`;
  if (child.row?.relation) return child.row.relation;
  return null;
}

function findAllSessions(nodes: TreeNode[]): Session[] {
  const out: Session[] = [];
  const stack = [...nodes];
  while (stack.length) {
    const n = stack.pop()!;
    if (n.kind === "session" && n.row && !n.context) out.push(n.row);
    for (const c of n.children) stack.push(c);
  }
  return out;
}

function computeAggregate(
  members: Session[],
  estimates: Record<string, number>,
): AggregateStats {
  let fresh = 0;
  let unclassifiedInput = 0;
  let cacheRead = 0;
  let cacheWrite = 0;
  let output = 0;
  let input = 0;
  let measurable = 0;
  let cacheMeasurable = 0;
  let cacheMeasurableTotal = 0;
  let costSum = 0;
  let costCount = 0;
  let estSum = 0;
  let estCount = 0;
  let linesAdded: number | null = null;
  let linesRemoved: number | null = null;
  const bySource = new Map<string, SourceShare>();
  const byModel = new Map<string, number>();
  const byId = new Map<string, Session>(members.map((s) => [s.id, s]));
  // Wrapper-covered-once rule over the members of this aggregate (`lib/accounting`): a wrapper
  // whose wrapped session is also a member adds no tokens, cost or estimate to any sum here.
  const covered = coveredWrapperIds(members);
  let sampleCwd: string | null = null;

  const hasTreeCostAncestor = (s: Session): boolean => {
    const seen = new Set<string>([s.id]);
    let cur = s.parent_id;
    while (cur && !seen.has(cur)) {
      seen.add(cur);
      const anc = byId.get(cur);
      if (!anc) break;
      if (
        anc.cost_scope === "tree" &&
        anc.cost_usd !== null &&
        Number.isFinite(anc.cost_usd) &&
        anc.cost_usd >= 0
      ) {
        return true;
      }
      cur = anc.parent_id;
    }
    if (s.root_id && s.root_id !== s.id) {
      const root = byId.get(s.root_id);
      if (
        root &&
        root.cost_scope === "tree" &&
        root.cost_usd !== null &&
        Number.isFinite(root.cost_usd) &&
        root.cost_usd >= 0
      ) {
        return true;
      }
    }
    return false;
  };

  for (const s of members) {
    if (!sampleCwd && s.cwd) sampleCwd = s.cwd;
    if (s.lines_added !== null) linesAdded = (linesAdded ?? 0) + s.lines_added;
    if (s.lines_removed !== null) linesRemoved = (linesRemoved ?? 0) + s.lines_removed;
    if (s.model) byModel.set(s.model, (byModel.get(s.model) ?? 0) + 1);
    const srcCur = bySource.get(s.source) ?? { tokens: 0, measurable: 0, sessions: 0, covered: 0 };
    srcCur.sessions += 1;
    bySource.set(s.source, srcCur);
    if (covered.has(s.id)) {
      srcCur.covered += 1;
      continue;
    }
    if (s.input_tokens !== null && s.output_tokens !== null) {
      measurable += 1;
      srcCur.measurable += 1;
      const rowTotal = s.input_tokens + s.output_tokens;
      input += s.input_tokens;
      output += s.output_tokens;
      srcCur.tokens += rowTotal;
      if (s.cache_read_tokens !== null && s.cache_write_tokens !== null) {
        cacheMeasurable += 1;
        cacheMeasurableTotal += rowTotal;
        cacheRead += s.cache_read_tokens;
        cacheWrite += s.cache_write_tokens;
        fresh += Math.max(0, s.input_tokens - s.cache_read_tokens - s.cache_write_tokens);
      } else {
        unclassifiedInput += s.input_tokens;
      }
    }
    if (
      s.cost_usd !== null &&
      Number.isFinite(s.cost_usd) &&
      s.cost_usd >= 0 &&
      !hasTreeCostAncestor(s)
    ) {
      costSum += s.cost_usd;
      costCount += 1;
    }
    const est = estimates[s.id];
    if (est !== undefined && Number.isFinite(est)) {
      estSum += est;
      estCount += 1;
    }
  }

  const total = input + output;
  const cacheTotal = cacheRead + cacheWrite;
  const cacheFrac =
    cacheMeasurable > 0 && cacheMeasurableTotal > 0 ? cacheTotal / cacheMeasurableTotal : null;
  const sourceRanked = [...bySource.entries()].sort((a, b) => {
    if ((b[1].measurable > 0) !== (a[1].measurable > 0)) {
      return b[1].measurable > 0 ? 1 : -1;
    }
    return b[1].tokens - a[1].tokens || b[1].sessions - a[1].sessions;
  });
  const modelRanked = [...byModel.entries()].sort((a, b) => b[1] - a[1]).slice(0, 6);
  const largest = [...members]
    .filter((s) => s.input_tokens !== null && s.output_tokens !== null)
    .sort((a, b) => b.input_tokens! + b.output_tokens! - (a.input_tokens! + a.output_tokens!))
    .slice(0, 6);

  return {
    fresh,
    unclassifiedInput,
    cacheRead,
    cacheWrite,
    output,
    input,
    total,
    measurable,
    cacheMeasurable,
    cacheFrac,
    costUsd: costCount > 0 ? costSum : null,
    costRows: costCount,
    estUsd: estCount > 0 ? estSum : null,
    linesAdded,
    linesRemoved,
    counted: members.length - covered.size,
    coveredWrappers: covered.size,
    sourceRanked,
    modelRanked,
    largest,
    sampleCwd,
  };
}

export function Inspector({
  node,
  missingSelectionNotice = null,
  onDismissMissingSelection,
  payload,
  nowSec,
  widthPx = 368,
  inDrawer = false,
  showTaskLabels = true,
  onClose,
  onSelectIid,
  onNotify,
}: InspectorProps) {
  const effectiveNow = nowSec ?? payload.collected_at;
  const [tab, setTab] = useState<InspectorTab>("overview");
  const [menuOpen, setMenuOpen] = useState(false);
  const menuRef = useRef<HTMLDivElement>(null);
  const tabRefs = useRef<Partial<Record<InspectorTab, HTMLButtonElement | null>>>({});

  // Reset dropdown whenever selection changes
  useEffect(() => {
    setMenuOpen(false);
  }, [node?.iid]);

  // Close actions menu on outside click or Escape
  useEffect(() => {
    if (!menuOpen) return;
    const onPointerDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        setMenuOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      // Capture phase + containment check: Escape inside the actions menu closes only the menu,
      // never the surrounding drawer; Escape elsewhere is left to the top-most layer.
      if (e.key === "Escape" && menuRef.current && menuRef.current.contains(e.target as Node)) {
        e.preventDefault();
        e.stopPropagation();
        setMenuOpen(false);
        menuRef.current.querySelector<HTMLButtonElement>('button[aria-haspopup="menu"]')?.focus();
      }
    };
    const onFocusIn = (e: FocusEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        setMenuOpen(false);
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown, true);
    document.addEventListener("focusin", onFocusIn);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown, true);
      document.removeEventListener("focusin", onFocusIn);
    };
  }, [menuOpen]);

  const allViewSessions = useMemo(() => findAllSessions(payload.tree), [payload.tree]);

  const viewSummary = useMemo(() => {
    const bySource = new Map<string, SourceShare>();
    const highContext: { session: Session; ratio: number; label: string; severity: "warn" | "error" }[] = [];
    // Source shares split the view total, so the wrapper rule is decided on the whole view.
    const covered = coveredWrapperIds(allViewSessions);

    for (const s of allViewSessions) {
      const cur = bySource.get(s.source) ?? { tokens: 0, measurable: 0, sessions: 0, covered: 0 };
      cur.sessions += 1;
      if (covered.has(s.id)) {
        cur.covered += 1;
      } else if (s.input_tokens !== null && s.output_tokens !== null) {
        cur.measurable += 1;
        cur.tokens += s.input_tokens + s.output_tokens;
      }
      bySource.set(s.source, cur);

      const ctx = formatContext(s.context_tokens, s.context_limit);
      if (ctx.ratio !== null && (ctx.severity === "warn" || ctx.severity === "error")) {
        highContext.push({
          session: s,
          ratio: ctx.ratio,
          label: ctx.label,
          severity: ctx.severity,
        });
      }
    }

    const sourceRanked = [...bySource.entries()].sort((a, b) => {
      if ((b[1].measurable > 0) !== (a[1].measurable > 0)) {
        return b[1].measurable > 0 ? 1 : -1;
      }
      return b[1].tokens - a[1].tokens || b[1].sessions - a[1].sessions;
    });
    const totalSourceTok = sourceRanked.reduce((acc, [, v]) => acc + v.tokens, 0);
    const anyMeasurable = sourceRanked.some(([, v]) => v.measurable > 0);
    const largest = [...allViewSessions]
      .filter((s) => s.input_tokens !== null && s.output_tokens !== null)
      .sort((a, b) => b.input_tokens! + b.output_tokens! - (a.input_tokens! + a.output_tokens!))
      .slice(0, 6);
    highContext.sort((a, b) => b.ratio - a.ratio);

    return { sourceRanked, totalSourceTok, anyMeasurable, largest, highContext: highContext.slice(0, 5) };
  }, [allViewSessions]);

  const isChain = node?.kind === "chain";
  const isAggregate = node !== null && node.row === null;

  // Chain nodes aggregate strictly across non-context direct segment rows (`node.children`),
  // never re-adding the representative tail `node.row` on top of the segments.
  const memberSessions = useMemo(() => {
    if (!node) return [];
    if (isAggregate) return findAllSessions(node.children);
    if (isChain) {
      const segs = node.children
        .filter((c) => !c.context && c.row !== null)
        .map((c) => c.row!);
      return segs.length > 0 ? segs : node.row && !node.context ? [node.row] : [];
    }
    return [];
  }, [node, isAggregate, isChain]);

  const agg = useMemo<AggregateStats | null>(() => {
    if (!node || (!isAggregate && !isChain)) return null;
    return computeAggregate(memberSessions, payload.estimates);
  }, [node, isAggregate, isChain, memberSessions, payload.estimates]);

  const copyText = async (label: string, text: string) => {
    try {
      await navigator.clipboard.writeText(text);
      onNotify(`Copied ${label}`);
    } catch {
      onNotify("Clipboard unavailable");
    }
    setMenuOpen(false);
  };

  const handleTabKeyDown = (e: React.KeyboardEvent, current: InspectorTab) => {
    const idx = TAB_ORDER.indexOf(current);
    let nextIdx: number | null = null;
    if (e.key === "ArrowRight") nextIdx = (idx + 1) % TAB_ORDER.length;
    else if (e.key === "ArrowLeft") nextIdx = (idx - 1 + TAB_ORDER.length) % TAB_ORDER.length;
    else if (e.key === "Home") nextIdx = 0;
    else if (e.key === "End") nextIdx = TAB_ORDER.length - 1;
    if (nextIdx !== null) {
      e.preventDefault();
      const target = TAB_ORDER[nextIdx];
      setTab(target);
      tabRefs.current[target]?.focus();
    }
  };

  // No selection -> View Summary (NO duplicate Total Tokens / Recorded Cost cards!)
  if (!node) {
    return (
      <aside
        aria-label="View summary"
        style={inDrawer ? undefined : { width: `${widthPx}px` }}
        className={`flex shrink-0 flex-col overflow-y-auto bg-[var(--bg-panel)] p-3.5 select-none ${
          inDrawer ? "h-full w-full" : "border-l border-[var(--border-subtle)]"
        }`}
      >
        <div className="flex items-center justify-between border-b border-[var(--border-subtle)] pb-2.5">
          <div className="min-w-0">
            <div className="text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
              View Summary
            </div>
            <div className="text-[length:var(--font-heading)] font-semibold text-[var(--text-1)]">
              {payload.filtered_count} {payload.filtered_count === 1 ? "session" : "sessions"} in view
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="flex h-7 w-7 items-center justify-center rounded text-[var(--text-3)] hover:bg-[var(--bg-raised)] hover:text-[var(--text-1)]"
            aria-label="Hide inspector"
          >
            <X className="h-4 w-4" aria-hidden="true" />
          </button>
        </div>

        {missingSelectionNotice && (
          <div
            role="status"
            className="mt-3 flex items-start justify-between gap-2 rounded-[var(--radius-sm)] border border-[var(--state-warn)]/40 bg-[var(--state-warn-bg)] px-2.5 py-2 text-[length:var(--font-meta)] text-[var(--state-warn)]"
          >
            <span>{missingSelectionNotice}</span>
            {onDismissMissingSelection && (
              <button
                type="button"
                onClick={onDismissMissingSelection}
                className="shrink-0 rounded px-1 text-[length:var(--font-meta)] underline hover:text-[var(--text-1)]"
              >
                Dismiss
              </button>
            )}
          </div>
        )}

        {/* High Context Attention Section (>= 80% / >= 95%) */}
        {viewSummary.highContext.length > 0 && (
          <div className="mt-3.5">
            <div className="mb-1.5 text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
              High Context Usage (&gt;=80%)
            </div>
            <div className="flex flex-col gap-1">
              {viewSummary.highContext.map(({ session: s, label, severity }) => (
                <button
                  key={s.id}
                  type="button"
                  onClick={() => onSelectIid(s.id)}
                  className="flex items-center justify-between gap-2 rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-raised)] px-2.5 py-1.5 text-left hover:border-[var(--border-control)] hover:bg-[var(--bg-hover)]"
                >
                  <div className="min-w-0">
                    <div className="truncate text-[length:var(--font-table)] text-[var(--text-1)]">
                      {displayTitle(s.title, s.agent_name, s.task_label, s.id, { showTaskLabels })}
                    </div>
                    <div className="truncate text-[length:var(--font-meta)] text-[var(--text-3)]">
                      {s.source}
                      {s.model ? ` · ${s.model}` : ""}
                    </div>
                  </div>
                  <span
                    className={`font-mono-num shrink-0 rounded px-1.5 py-0.5 text-[length:var(--font-meta)] font-semibold ${
                      severity === "error"
                        ? "bg-[var(--state-error-bg)] text-[var(--state-error)]"
                        : "bg-[var(--state-warn-bg)] text-[var(--state-warn)]"
                    }`}
                  >
                    {severity === "error" ? "!! " : "! "}
                    {label}
                  </span>
                </button>
              ))}
            </div>
          </div>
        )}

        {/* Source Distribution (explains missing token data instead of drawing an empty chart) */}
        <div className="mt-4">
          <div className="mb-2 text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
            Token Share by Source
          </div>
          {!viewSummary.anyMeasurable && (
            <p className="mb-2 rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-raised)] px-2.5 py-1.5 text-[length:var(--font-meta)] text-[var(--text-3)]">
              No token measurements recorded for sessions in this view.
            </p>
          )}
          {viewSummary.sourceRanked.length > 0 && (
            <div className="flex flex-col gap-2">
              {viewSummary.sourceRanked.map(([src, st]) => {
                const color = payload.source_colors[src] ?? DEFAULT_SOURCE_COLORS[src] ?? "#8e9db2";
                const measured = st.measurable > 0;
                const pct =
                  measured && viewSummary.totalSourceTok > 0
                    ? Math.round((st.tokens / viewSummary.totalSourceTok) * 100)
                    : 0;
                return (
                  <div key={src} className="flex flex-col gap-1">
                    <div className="flex items-center justify-between text-[length:var(--font-table)]">
                      <span className="flex items-center gap-1.5 text-[var(--text-2)]">
                        <span
                          className="h-2 w-2 rounded-[2px]"
                          style={{ backgroundColor: color }}
                        />
                        {src}
                        <span className="font-mono-num text-[length:var(--font-meta)] text-[var(--text-3)]">
                          ({st.sessions})
                        </span>
                      </span>
                      <span className="font-mono-num text-[var(--text-1)]">
                        {measured ? (
                          <>
                            {formatTokens(st.tokens)}{" "}
                            <span className="text-[var(--text-3)]">({pct}%)</span>
                          </>
                        ) : (
                          <span
                            className="text-[var(--text-3)]"
                            title={
                              st.covered > 0
                                ? "Wrapper sessions: tokens counted via the wrapped session"
                                : "No token breakdown in source"
                            }
                          >
                            —
                          </span>
                        )}
                      </span>
                    </div>
                    {measured && st.tokens > 0 && (
                      <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-raised)]">
                        <div
                          className="h-full rounded-full"
                          style={{ width: `${Math.max(2, pct)}%`, backgroundColor: color }}
                        />
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </div>

        {/* Largest Sessions */}
        <div className="mt-4">
          <div className="mb-1.5 text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
            Largest Sessions
          </div>
          {viewSummary.largest.length === 0 ? (
            <p className="text-[length:var(--font-meta)] text-[var(--text-3)]">
              No sessions with measurable token counts in this view.
            </p>
          ) : (
            <div className="flex flex-col gap-1">
              {viewSummary.largest.map((s) => (
                <button
                  key={s.id}
                  type="button"
                  onClick={() => onSelectIid(s.id)}
                  className="flex items-center justify-between rounded-[var(--radius-sm)] px-2 py-1.5 text-left hover:bg-[var(--bg-raised)]"
                >
                  <div className="min-w-0 pr-2">
                    <div className="truncate text-[length:var(--font-table)] text-[var(--text-1)]">
                      {displayTitle(s.title, s.agent_name, s.task_label, s.id, { showTaskLabels })}
                    </div>
                    <div className="truncate text-[length:var(--font-meta)] text-[var(--text-3)]">
                      {s.source} {s.model ? `· ${s.model}` : ""}
                    </div>
                  </div>
                  <span className="font-mono-num shrink-0 text-[length:var(--font-table)] text-[var(--text-1)]">
                    {formatTokens((s.input_tokens ?? 0) + (s.output_tokens ?? 0))}
                  </span>
                </button>
              ))}
            </div>
          )}
        </div>
      </aside>
    );
  }

  const row = node.row;
  const source = row?.source ?? (node.kind === "group" && node.key !== "__running__" ? node.key : "");
  const srcColor = payload.source_colors[source] ?? DEFAULT_SOURCE_COLORS[source] ?? "#8e9db2";
  const title =
    node.kind === "group" && node.key === "__running__"
      ? "Running & Open"
      : node.kind === "project"
        ? node.key || "Unassigned / Scratch"
        : node.kind === "bundle"
          ? `Cron · ${node.children.length} runs`
          : (node.title ??
            displayTitle(row?.title, row?.agent_name, row?.task_label, node.key, { showTaskLabels }));

  const breadcrumb = [
    isChain
      ? `CHAIN · ${node.children.length} SEGMENTS`
      : node.kind === "project"
        ? "PROJECT"
        : node.kind.toUpperCase(),
    source || null,
    row?.project || null,
  ]
    .filter(Boolean)
    .join(" › ");

  const childrenMeta = classifyChildrenTab(node);
  const links: ResolvedLink[] = row ? (payload.links[row.id] ?? []) : [];
  const burnRate = row ? (payload.burn_rates[row.id] ?? null) : null;
  const estimateUsd =
    isChain || isAggregate ? (agg?.estUsd ?? null) : row ? (payload.estimates[row.id] ?? null) : null;
  const costUsd = isChain || isAggregate ? (agg?.costUsd ?? null) : (row?.cost_usd ?? null);
  const ownTotal = isChain
    ? agg && agg.measurable > 0
      ? agg.total
      : node.stats.own_tokens
    : isAggregate
      ? agg && agg.measurable > 0
        ? agg.total
        : null
      : node.stats.own_tokens;
  const freshIn =
    !isChain &&
    row &&
    row.input_tokens !== null &&
    row.cache_read_tokens !== null &&
    row.cache_write_tokens !== null
      ? Math.max(0, row.input_tokens - row.cache_read_tokens - row.cache_write_tokens)
      : null;
  const ctxInfo = formatContext(row?.context_tokens, row?.context_limit);
  const startTs = isChain
    ? (node.stats.earliest ?? row?.started_at)
    : (row?.started_at ?? node.stats.earliest);
  const endTs =
    node.stats.active > 0 || row?.status === "active"
      ? effectiveNow
      : (row?.ended_at ?? row?.updated_at ?? node.stats.latest);

  const validRateLimit =
    row?.rate_limit && Number.isFinite(row.rate_limit.used_percent) ? row.rate_limit : null;

  const hasSubtreeDiff =
    !isAggregate &&
    node.stats.subtree_tokens !== null &&
    node.stats.subtree_tokens !== ownTotal;

  const isTreeCostScope = !isAggregate && !isChain && row?.cost_scope === "tree";

  const tabItems: [InspectorTab, string][] = [
    ["overview", "Overview"],
    ["tokens", "Tokens"],
    ["children", childrenMeta.tabLabel],
    ["evidence", "Evidence"],
  ];

  return (
    <aside
      aria-label="Session details"
      style={inDrawer ? undefined : { width: `${widthPx}px` }}
      className={`flex shrink-0 flex-col bg-[var(--bg-panel)] ${
        inDrawer ? "h-full w-full" : "border-l border-[var(--border-subtle)]"
      }`}
    >
      {/* Compact Header (keeps tab bar & first content visible at 580px height) */}
      <div className="shrink-0 border-b border-[var(--border-subtle)] px-3.5 py-2.5">
        <div className="flex items-start justify-between gap-2">
          <div className="min-w-0">
            <div className="truncate text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
              {breadcrumb}
            </div>
            <h2 className="mt-0.5 break-words text-[length:var(--font-heading)] font-semibold leading-snug text-[var(--text-1)]">
              {title}
            </h2>
          </div>

          <div ref={menuRef} className="relative flex shrink-0 items-center gap-1">
            {row && (
              <button
                type="button"
                onClick={() => setMenuOpen((v) => !v)}
                aria-haspopup="menu"
                aria-expanded={menuOpen}
                className="flex h-7 w-7 items-center justify-center rounded text-[var(--text-3)] hover:bg-[var(--bg-raised)] hover:text-[var(--text-1)]"
                aria-label="Session actions"
              >
                <MoreHorizontal className="h-4 w-4" aria-hidden="true" />
              </button>
            )}
            <button
              type="button"
              onClick={onClose}
              className="flex h-7 w-7 items-center justify-center rounded text-[var(--text-3)] hover:bg-[var(--bg-raised)] hover:text-[var(--text-1)]"
              aria-label="Hide inspector"
            >
              <X className="h-4 w-4" aria-hidden="true" />
            </button>

            {menuOpen && row && (
              <div
                role="menu"
                aria-label="Session actions"
                className="absolute right-0 top-8 z-30 w-44 rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] py-1 shadow-xl"
              >
                <button
                  type="button"
                  role="menuitem"
                  onClick={() => copyText("ID", row.id)}
                  className="flex w-full items-center gap-2 px-3 py-1.5 text-left text-[length:var(--font-table)] text-[var(--text-1)] hover:bg-[var(--bg-selected)]"
                >
                  <Copy className="h-3.5 w-3.5 text-[var(--text-3)]" aria-hidden="true" />
                  Copy ID
                </button>
                <button
                  type="button"
                  role="menuitem"
                  onClick={() => copyText("path", row.path)}
                  className="flex w-full items-center gap-2 px-3 py-1.5 text-left text-[length:var(--font-table)] text-[var(--text-1)] hover:bg-[var(--bg-selected)]"
                >
                  <Copy className="h-3.5 w-3.5 text-[var(--text-3)]" aria-hidden="true" />
                  Copy source path
                </button>
                {isTauri() && (
                  <button
                    type="button"
                    role="menuitem"
                    onClick={() => {
                      setMenuOpen(false);
                      void revealItemInDir(row.path).catch(() =>
                        onNotify("Unable to reveal source path"),
                      );
                    }}
                    className="flex w-full items-center gap-2 px-3 py-1.5 text-left text-[length:var(--font-table)] text-[var(--text-1)] hover:bg-[var(--bg-selected)]"
                  >
                    <FolderOpen className="h-3.5 w-3.5 text-[var(--text-3)]" aria-hidden="true" />
                    Reveal in folder
                  </button>
                )}
                {row.parent_id && (
                  <button
                    type="button"
                    role="menuitem"
                    onClick={() => {
                      setMenuOpen(false);
                      onSelectIid(row.parent_id!);
                    }}
                    className="flex w-full items-center gap-2 px-3 py-1.5 text-left text-[length:var(--font-table)] text-[var(--text-1)] hover:bg-[var(--bg-selected)]"
                  >
                    <ExternalLink className="h-3.5 w-3.5 text-[var(--text-3)]" aria-hidden="true" />
                    Jump to parent
                  </button>
                )}
              </div>
            )}
          </div>
        </div>

        {/* Status / Source / Channel / Context / Burn-Rate Pills */}
        <div className="mt-1.5 flex flex-wrap items-center gap-1.5 text-[length:var(--font-meta)]">
          {row && (
            <span
              className={`inline-flex items-center gap-1 rounded px-1.5 py-0.5 font-medium ${
                row.status === "active" || row.live
                  ? "bg-[var(--state-running-bg)] text-[var(--state-running)]"
                  : "bg-[var(--bg-raised)] text-[var(--text-2)]"
              }`}
            >
              <StatusGlyph status={row.status} live={row.live} size={10} />
              <span>{row.status === "active" ? "running" : row.live ? "open" : row.status}</span>
            </span>
          )}
          {node.context && (
            <span
              title="Ancestor shown for hierarchy context; excluded from filtered match counts"
              className="rounded border border-[var(--border-subtle)] bg-[var(--bg-raised)] px-1.5 py-0.5 text-[var(--text-3)]"
            >
              context ancestor
            </span>
          )}
          {source && (
            <span className="inline-flex items-center gap-1.5 rounded bg-[var(--bg-raised)] px-1.5 py-0.5 text-[var(--text-2)]">
              <span
                className="h-2 w-2 rounded-[2px]"
                style={{ backgroundColor: srcColor }}
              />
              {source}
            </span>
          )}
          {row?.channel && (
            <span className="rounded bg-[var(--bg-raised)] px-1.5 py-0.5 text-[var(--text-3)]">
              {row.channel}
            </span>
          )}
          {burnRate !== null && burnRate > 0 && (
            <span
              className="font-mono-num rounded bg-[var(--state-running-bg)] px-1.5 py-0.5 text-[var(--state-running)]"
              title="Recent token burn rate (10-min rolling window)"
            >
              {formatBurnRate(burnRate)}
            </span>
          )}
        </div>

        {/* Compact 2x2 Key Metrics Strip (fits easily within 580px height) */}
        <div className="mt-2.5 grid grid-cols-2 gap-1.5">
          <MetricCard
            label={isAggregate ? "Aggregated Tokens" : isChain ? "Chain Tokens" : "Own Tokens"}
            value={formatTokens(ownTotal)}
            sub={
              (isAggregate || isChain) && agg
                ? `${agg.measurable}/${agg.counted} measured${
                    agg.coveredWrappers > 0
                      ? ` · ${agg.coveredWrappers} ${agg.coveredWrappers === 1 ? "wrapper" : "wrappers"} via wrapped session`
                      : ""
                  }${hasSubtreeDiff ? ` · Subtree ${formatTokens(node.stats.subtree_tokens)}` : ""}`
                : hasSubtreeDiff
                  ? `Subtree tokens: ${formatTokens(node.stats.subtree_tokens)}`
                  : undefined
            }
          />
          <MetricCard
            label={isTreeCostScope ? "Cost (tree scope)" : "Cost"}
            value={formatUsd(costUsd)}
            sub={
              isTreeCostScope
                ? "Includes subagents"
                : estimateUsd !== null
                  ? `Est. ${formatUsd(estimateUsd)}`
                  : !isChain && !isAggregate && row?.cost_kind
                    ? row.cost_kind
                    : (isAggregate || isChain) && agg && agg.costRows > 0
                      ? `${agg.costRows}/${agg.counted} rows`
                      : undefined
            }
          />
          <MetricCard
            label={isAggregate ? "Sessions" : isChain ? "Chain Duration" : "Duration"}
            value={isAggregate ? String(node.stats.sessions) : formatDuration(startTs, endTs)}
            sub={
              isChain
                ? `${node.children.length} segments${node.stats.subagents > 0 ? ` · ${node.stats.subagents} sub` : ""}`
                : isAggregate
                  ? `${node.children.length} direct`
                  : node.stats.subagents > 0
                    ? `${node.stats.subagents} ${node.stats.subagents === 1 ? "subagent" : "subagents"} total`
                    : formatRelative(node.stats.latest, effectiveNow)
            }
          />
          <MetricCard
            label={isAggregate ? "Cache Efficiency" : "Context"}
            value={isAggregate ? formatPercent(agg?.cacheFrac, 0) : ctxInfo.label}
            valueTone={
              !isAggregate && ctxInfo.severity === "error"
                ? "error"
                : !isAggregate && ctxInfo.severity === "warn"
                  ? "warn"
                  : "default"
            }
            sub={
              isAggregate && agg
                ? `${agg.sourceRanked.length} ${agg.sourceRanked.length === 1 ? "source" : "sources"}`
                : row?.context_tokens !== null && row?.context_tokens !== undefined
                  ? `${formatTokens(row.context_tokens)}${
                      row.context_limit ? ` / ${formatTokens(row.context_limit)}` : " (limit unknown)"
                    }`
                  : undefined
            }
          />
        </div>
      </div>

      {/* Keyboard-accessible Tab Bar */}
      <div
        role="tablist"
        aria-label="Inspector sections"
        className="flex shrink-0 border-b border-[var(--border-subtle)] px-2 text-[length:var(--font-table)] select-none"
      >
        {tabItems.map(([k, label]) => (
          <button
            key={k}
            id={`inspector-tab-${k}`}
            ref={(el) => {
              tabRefs.current[k] = el;
            }}
            type="button"
            role="tab"
            tabIndex={tab === k ? 0 : -1}
            aria-selected={tab === k}
            aria-controls={`inspector-panel-${k}`}
            onClick={() => setTab(k)}
            onKeyDown={(e) => handleTabKeyDown(e, k)}
            className={`relative px-2.5 py-2 font-medium transition-colors ${
              tab === k
                ? "text-[var(--text-1)]"
                : "text-[var(--text-3)] hover:text-[var(--text-1)]"
            }`}
          >
            {label}
            {k === "children" && node.children.length > 0 && (
              <span
                className="font-mono-num ml-1 text-[length:var(--font-meta)] text-[var(--text-3)]"
                title={childrenMeta.subHeading ?? undefined}
              >
                {node.kind === "session" &&
                !childrenMeta.isMixed &&
                node.stats.subagents > node.children.length
                  ? `(${node.children.length}/${node.stats.subagents})`
                  : `(${node.children.length})`}
              </span>
            )}
            {tab === k && (
              <span className="absolute inset-x-2 bottom-0 h-[2px] rounded-full bg-[var(--text-1)]" />
            )}
          </button>
        ))}
      </div>

      {/* Scrollable Tab Body */}
      <div
        role="tabpanel"
        id={`inspector-panel-${tab}`}
        aria-labelledby={`inspector-tab-${tab}`}
        className="min-h-0 flex-1 overflow-y-auto p-3.5 text-[length:var(--font-table)]"
      >
        {tab === "overview" && isAggregate && agg && (
          <div className="flex flex-col gap-4">
            {agg.total > 0 ? (
              <div>
                <div className="mb-1.5 flex items-center justify-between text-[length:var(--font-meta)]">
                  <span className="font-semibold tracking-wider text-[var(--text-3)] uppercase">
                    Token Split
                  </span>
                  <span className="font-mono-num text-[var(--text-2)]">
                    {formatExact(agg.total)} total
                  </span>
                </div>
                {agg.cacheMeasurable > 0 && agg.unclassifiedInput === 0 ? (
                  <TokenBar
                    fresh={agg.fresh}
                    cacheRead={agg.cacheRead}
                    cacheWrite={agg.cacheWrite}
                    output={agg.output}
                  />
                ) : (
                  <SimpleTokenBar input={agg.input} output={agg.output} />
                )}
              </div>
            ) : (
              <p className="rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-raised)] px-2.5 py-2 text-[length:var(--font-meta)] text-[var(--text-3)]">
                {agg.measurable > 0
                  ? `0 tokens measured across ${agg.measurable} ${agg.measurable === 1 ? "session" : "sessions"} in this group.`
                  : "No token measurements recorded for sessions in this group."}
              </p>
            )}

            {agg.sourceRanked.length > 0 && (
              <div>
                <div className="mb-1.5 text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
                  By Agent / Source
                </div>
                <div className="flex flex-col gap-2">
                  {agg.sourceRanked.map(([src, st]) => {
                    const color =
                      payload.source_colors[src] ?? DEFAULT_SOURCE_COLORS[src] ?? "#8e9db2";
                    const measured = st.measurable > 0;
                    const pct =
                      measured && agg.total > 0 ? Math.round((st.tokens / agg.total) * 100) : 0;
                    return (
                      <div key={src} className="flex flex-col gap-1">
                        <div className="flex items-center justify-between text-[length:var(--font-table)]">
                          <span className="flex items-center gap-1.5 text-[var(--text-2)]">
                            <span
                              className="h-2 w-2 rounded-[2px]"
                              style={{ backgroundColor: color }}
                            />
                            {src}
                            <span className="font-mono-num text-[length:var(--font-meta)] text-[var(--text-3)]">
                              ({st.sessions})
                            </span>
                          </span>
                          <span className="font-mono-num text-[var(--text-1)]">
                            {measured ? (
                              <>
                                {formatTokens(st.tokens)}{" "}
                                {st.tokens > 0 && (
                                  <span className="text-[var(--text-3)]">({pct}%)</span>
                                )}
                              </>
                            ) : (
                              <span
                                className="text-[var(--text-3)]"
                                title={
                                  st.covered > 0
                                    ? "Wrapper sessions: tokens counted via the wrapped session"
                                    : undefined
                                }
                              >
                                —
                              </span>
                            )}
                          </span>
                        </div>
                        {measured && st.tokens > 0 && (
                          <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-raised)]">
                            <div
                              className="h-full rounded-full"
                              style={{ width: `${Math.max(2, pct)}%`, backgroundColor: color }}
                            />
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            )}

            {agg.modelRanked.length > 0 && (
              <div>
                <div className="mb-1.5 text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
                  Models Used
                </div>
                <div className="flex flex-wrap gap-1.5">
                  {agg.modelRanked.map(([m, cnt]) => (
                    <span
                      key={m}
                      className="font-mono-num rounded border border-[var(--border-subtle)] bg-[var(--bg-raised)] px-2 py-0.5 text-[length:var(--font-meta)] text-[var(--text-2)]"
                    >
                      {m} <span className="text-[var(--text-3)]">×{cnt}</span>
                    </span>
                  ))}
                </div>
              </div>
            )}

            {(agg.sampleCwd || agg.linesAdded !== null || agg.linesRemoved !== null) && (
              <div>
                <div className="mb-1.5 text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
                  Details
                </div>
                <dl className="grid grid-cols-[5.625rem_1fr] gap-y-1.5">
                  <DetailRow label="Workspace" value={agg.sampleCwd} mono />
                  <DetailRow
                    label="Code Diff"
                    value={
                      agg.linesAdded !== null || agg.linesRemoved !== null
                        ? `+${agg.linesAdded ?? "—"} / -${agg.linesRemoved ?? "—"}`
                        : null
                    }
                    mono
                  />
                  <DetailRow
                    label="Last Active"
                    value={node.stats.latest ? formatDateTime(node.stats.latest) : null}
                    mono
                  />
                </dl>
              </div>
            )}

            {agg.largest.length > 0 && (
              <div>
                <div className="mb-1.5 text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
                  Largest Sessions
                </div>
                <div className="flex flex-col gap-1">
                  {agg.largest.map((s) => (
                    <button
                      key={s.id}
                      type="button"
                      onClick={() => onSelectIid(s.id)}
                      className="flex items-center justify-between rounded-[var(--radius-sm)] px-2 py-1.5 text-left hover:bg-[var(--bg-raised)]"
                    >
                      <div className="min-w-0 pr-2">
                        <div className="truncate text-[length:var(--font-table)] text-[var(--text-1)]">
                          {displayTitle(s.title, s.agent_name, s.task_label, s.id, {
                            showTaskLabels,
                          })}
                        </div>
                        <div className="truncate text-[length:var(--font-meta)] text-[var(--text-3)]">
                          {s.source} {s.model ? `· ${s.model}` : ""}
                        </div>
                      </div>
                      <span className="font-mono-num shrink-0 text-[length:var(--font-table)] text-[var(--text-1)]">
                        {formatTokens((s.input_tokens ?? 0) + (s.output_tokens ?? 0))}
                      </span>
                    </button>
                  ))}
                </div>
              </div>
            )}
          </div>
        )}

        {tab === "overview" && !isAggregate && (
          <div className="flex flex-col gap-4">
            {/* Stacked Token Bar */}
            {isChain && agg && agg.total > 0 ? (
              <div>
                <div className="mb-1.5 flex items-center justify-between text-[length:var(--font-meta)]">
                  <span className="font-semibold tracking-wider text-[var(--text-3)] uppercase">
                    Chain Token Split
                  </span>
                  <span className="font-mono-num text-[var(--text-2)]">
                    {formatExact(agg.total)} total
                  </span>
                </div>
                {agg.cacheMeasurable > 0 && agg.unclassifiedInput === 0 ? (
                  <TokenBar
                    fresh={agg.fresh}
                    cacheRead={agg.cacheRead}
                    cacheWrite={agg.cacheWrite}
                    output={agg.output}
                  />
                ) : (
                  <SimpleTokenBar input={agg.input} output={agg.output} />
                )}
              </div>
            ) : row && ownTotal !== null && ownTotal > 0 ? (
              <div>
                <div className="mb-1.5 flex items-center justify-between text-[length:var(--font-meta)]">
                  <span className="font-semibold tracking-wider text-[var(--text-3)] uppercase">
                    Token Split
                  </span>
                  <span className="font-mono-num text-[var(--text-2)]">
                    {formatExact(ownTotal)} own
                  </span>
                </div>
                {freshIn !== null ? (
                  <TokenBar
                    fresh={freshIn}
                    cacheRead={row.cache_read_tokens ?? 0}
                    cacheWrite={row.cache_write_tokens ?? 0}
                    output={row.output_tokens ?? 0}
                  />
                ) : (
                  <SimpleTokenBar
                    input={row.input_tokens ?? 0}
                    output={row.output_tokens ?? 0}
                  />
                )}
              </div>
            ) : (
              <p className="rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-raised)] px-2.5 py-2 text-[length:var(--font-meta)] text-[var(--text-3)]">
                {ownTotal === 0
                  ? "0 own tokens measured for this session."
                  : "No own token measurements recorded for this session."}
              </p>
            )}

            {/* Cross-source links */}
            {links.length > 0 && (
              <div>
                <div className="mb-1.5 text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
                  Cross-Source Links
                </div>
                <div className="flex flex-col gap-1">
                  {links.map((lk) => (
                    <button
                      key={`${lk.kind}:${lk.target_id}`}
                      type="button"
                      onClick={() => onSelectIid(lk.target_id)}
                      className="flex items-center justify-between rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-raised)] px-2.5 py-1.5 text-left hover:border-[var(--border-control)] hover:bg-[var(--bg-hover)]"
                    >
                      <span className="text-[length:var(--font-meta)] text-[var(--text-3)]">
                        {lk.kind}
                      </span>
                      <span className="font-mono-num truncate pl-2 text-[length:var(--font-meta)] text-[var(--state-running)]">
                        {lk.target_id}
                      </span>
                    </button>
                  ))}
                </div>
              </div>
            )}

            {/* Rate Limit */}
            {validRateLimit && (
              <div>
                <div className="mb-1 flex items-center justify-between text-[length:var(--font-meta)]">
                  <span className="font-semibold tracking-wider text-[var(--text-3)] uppercase">
                    Rate Limit {validRateLimit.plan ? `(${validRateLimit.plan})` : ""}
                  </span>
                  <span className="font-mono-num text-[var(--text-1)]">
                    {Math.max(0, validRateLimit.used_percent).toFixed(0)}%
                  </span>
                </div>
                <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-raised)]">
                  <div
                    className="h-full rounded-full"
                    style={{
                      width: `${Math.min(100, Math.max(0, validRateLimit.used_percent))}%`,
                      backgroundColor:
                        validRateLimit.used_percent >= 90
                          ? "var(--state-error)"
                          : validRateLimit.used_percent >= 75
                            ? "var(--state-warn)"
                            : "#6b7d96",
                    }}
                  />
                </div>
              </div>
            )}

            {/* Details table */}
            {row && (
              <div>
                <div className="mb-1.5 text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
                  Details
                </div>
                <dl className="grid grid-cols-[7rem_1fr] gap-y-1.5 text-[length:var(--font-table)]">
                  <DetailRow label="Project" value={row.project} />
                  <DetailRow label="Branch" value={row.git_branch} mono />
                  <DetailRow label="Directory" value={row.cwd} mono />
                  <DetailRow label="Model" value={row.model} mono />
                  <DetailRow label="Reasoning Effort" value={row.reasoning_effort} mono />
                  <DetailRow label="Profile" value={row.profile} />
                  <DetailRow label="Agent" value={row.agent_name ?? row.agent_type} />
                  <DetailRow
                    label="Started"
                    value={startTs ? formatDateTime(startTs) : null}
                    mono
                  />
                  <DetailRow
                    label="Updated"
                    value={row.updated_at ? formatDateTime(row.updated_at) : null}
                    mono
                  />
                  <DetailRow
                    label="Messages"
                    value={row.message_count?.toLocaleString("en-US") ?? null}
                    mono
                  />
                  <DetailRow
                    label="Tool Calls"
                    value={row.tool_call_count?.toLocaleString("en-US") ?? null}
                    mono
                  />
                  <DetailRow
                    label="Code Diff"
                    value={
                      row.lines_added !== null || row.lines_removed !== null
                        ? `+${row.lines_added ?? "—"} / -${row.lines_removed ?? "—"}`
                        : null
                    }
                    mono
                  />
                  <DetailRow
                    label="Compactions"
                    value={row.compaction_count ? String(row.compaction_count) : null}
                    mono
                  />
                  <DetailRow
                    label="Errors"
                    value={row.error_count ? String(row.error_count) : null}
                    mono
                  />
                  <DetailRow label="Client" value={row.client_version} mono />
                </dl>
              </div>
            )}
          </div>
        )}

        {tab === "tokens" && (
          <div className="flex flex-col gap-4">
            {isChain && agg ? (
              <dl className="grid grid-cols-[7.75rem_1fr] gap-y-1.5">
                <DetailRow
                  label="Fresh Input"
                  value={formatExact(agg.cacheMeasurable > 0 ? agg.fresh : null)}
                  mono
                />
                <DetailRow
                  label="Cache Read"
                  value={formatExact(agg.cacheMeasurable > 0 ? agg.cacheRead : null)}
                  mono
                />
                <DetailRow
                  label="Cache Write"
                  value={formatExact(agg.cacheMeasurable > 0 ? agg.cacheWrite : null)}
                  mono
                />
                <DetailRow
                  label="Total Input"
                  value={formatExact(agg.measurable > 0 ? agg.input : null)}
                  mono
                />
                <DetailRow
                  label="Output"
                  value={formatExact(agg.measurable > 0 ? agg.output : null)}
                  mono
                />
                <DetailRow
                  label="Chain Own Total"
                  value={formatExact(agg.measurable > 0 ? agg.total : null)}
                  mono
                />
                <DetailRow
                  label="Subtree Total"
                  value={formatExact(node.stats.subtree_tokens)}
                  mono
                />
                <DetailRow label="Recorded Cost" value={formatUsd(agg.costUsd)} mono />
                <DetailRow label="OpenRouter Est." value={formatUsd(agg.estUsd)} mono />
              </dl>
            ) : row ? (
              <>
                <dl className="grid grid-cols-[7.75rem_1fr] gap-y-1.5">
                  <DetailRow label="Fresh Input" value={formatExact(freshIn)} mono />
                  <DetailRow label="Cache Read" value={formatExact(row.cache_read_tokens)} mono />
                  <DetailRow label="Cache Write" value={formatExact(row.cache_write_tokens)} mono />
                  <DetailRow label="Total Input" value={formatExact(row.input_tokens)} mono />
                  <DetailRow label="Output" value={formatExact(row.output_tokens)} mono />
                  <DetailRow
                    label="Reasoning (in Out)"
                    value={formatExact(row.reasoning_tokens)}
                    mono
                  />
                  <DetailRow label="Own Total" value={formatExact(ownTotal)} mono />
                  <DetailRow
                    label="Subtree Total"
                    value={formatExact(node.stats.subtree_tokens)}
                    mono
                  />
                  <DetailRow label="Burn Rate" value={formatBurnRate(burnRate)} mono />
                  <DetailRow
                    label={isTreeCostScope ? "Recorded Cost (tree)" : "Recorded Cost"}
                    value={formatUsd(row.cost_usd)}
                    mono
                  />
                  {isTreeCostScope && (
                    <DetailRow
                      label="Cost Scope"
                      value="tree (covers session + subagents)"
                    />
                  )}
                  <DetailRow label="OpenRouter Est." value={formatUsd(estimateUsd)} mono />
                </dl>

                {row.model_usage && row.model_usage.length > 0 && (
                  <div>
                    <div className="mb-1.5 text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
                      Per-Model Ledger ({row.model_usage.length})
                    </div>
                    <div className="flex flex-col gap-1.5">
                      {row.model_usage.map((mu, idx) => (
                        <div
                          key={`${mu.model}-${idx}`}
                          className="rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-raised)] p-2"
                        >
                          <div className="font-mono-num truncate text-[length:var(--font-meta)] font-medium text-[var(--text-1)]">
                            {mu.model}
                          </div>
                          <div className="font-mono-num mt-1 flex justify-between text-[length:var(--font-meta)] text-[var(--text-3)]">
                            <span>In {formatTokens(mu.input_tokens)}</span>
                            <span>Cache {formatTokens(mu.cache_read_tokens)}</span>
                            <span>Out {formatTokens(mu.output_tokens)}</span>
                          </div>
                        </div>
                      ))}
                    </div>
                  </div>
                )}
              </>
            ) : agg ? (
              <dl className="grid grid-cols-[7.75rem_1fr] gap-y-1.5">
                <DetailRow
                  label="Fresh Input"
                  value={formatExact(agg.cacheMeasurable > 0 ? agg.fresh : null)}
                  mono
                />
                <DetailRow
                  label="Cache Read"
                  value={formatExact(agg.cacheMeasurable > 0 ? agg.cacheRead : null)}
                  mono
                />
                <DetailRow
                  label="Cache Write"
                  value={formatExact(agg.cacheMeasurable > 0 ? agg.cacheWrite : null)}
                  mono
                />
                <DetailRow
                  label="Total Input"
                  value={formatExact(agg.measurable > 0 ? agg.input : null)}
                  mono
                />
                <DetailRow
                  label="Output"
                  value={formatExact(agg.measurable > 0 ? agg.output : null)}
                  mono
                />
                <DetailRow
                  label="Aggregated Total"
                  value={formatExact(agg.measurable > 0 ? agg.total : null)}
                  mono
                />
                <DetailRow label="Recorded Cost" value={formatUsd(agg.costUsd)} mono />
                <DetailRow label="OpenRouter Est." value={formatUsd(agg.estUsd)} mono />
              </dl>
            ) : (
              <p className="text-[var(--text-3)]">
                Select a session or project to view detailed token ledgers.
              </p>
            )}
          </div>
        )}

        {tab === "children" && (
          <div className="flex flex-col gap-2">
            {/* Explicit scope header: separates direct entry count from subtree total */}
            <div className="flex flex-wrap items-baseline justify-between gap-2 border-b border-[var(--border-subtle)] pb-1.5">
              <span className="text-[length:var(--font-meta)] font-semibold text-[var(--text-2)]">
                {childrenMeta.heading}
              </span>
              {childrenMeta.subHeading && (
                <span className="font-mono-num text-[length:var(--font-meta)] text-[var(--text-3)]">
                  {childrenMeta.subHeading}
                </span>
              )}
            </div>

            {node.children.length === 0 ? (
              <p className="text-[var(--text-3)]">No child segments or subagents.</p>
            ) : (
              <div className="flex flex-col gap-1.5">
                {node.children.map((child) => {
                  const childCtx = formatContext(
                    child.row?.context_tokens,
                    child.row?.context_limit,
                  );
                  const hasChildCtx = childCtx.label !== "—";
                  const childCtxTitle =
                    hasChildCtx && child.row
                      ? `Context: ${formatTokens(child.row.context_tokens)}${
                          child.row.context_limit
                            ? ` / ${formatTokens(child.row.context_limit)}`
                            : ""
                        }`
                      : undefined;
                  const metaLine = [child.row?.model, child.row?.reasoning_effort]
                    .filter(Boolean)
                    .join(" · ");
                  const relBadge = childRelationBadge(child);
                  const nestedCount = child.children.length;

                  return (
                    <button
                      key={child.iid}
                      type="button"
                      onClick={() => onSelectIid(child.iid)}
                      className="flex items-center justify-between gap-2 rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-raised)] px-2.5 py-2 text-left hover:border-[var(--border-control)] hover:bg-[var(--bg-hover)]"
                    >
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-1.5">
                          {child.row && (
                            <StatusGlyph status={child.row.status} live={child.row.live} size={10} />
                          )}
                          <span
                            className={`truncate font-medium ${
                              child.context ? "italic text-[var(--text-3)]" : "text-[var(--text-1)]"
                            }`}
                          >
                            {child.segment
                              ? `Segment ${child.segment[0]}/${child.segment[1]}`
                              : child.kind === "bundle"
                                ? `Cron · ${child.children.length} runs`
                                : (child.title ??
                                  displayTitle(
                                    child.row?.title,
                                    child.row?.agent_name,
                                    child.row?.task_label,
                                    child.key,
                                    { showTaskLabels },
                                  ))}
                          </span>
                          {(childrenMeta.isMixed || child.context) && relBadge && (
                            <span className="shrink-0 rounded border border-[var(--border-subtle)] bg-[var(--bg-app)] px-1 py-0.5 text-[length:var(--font-meta)] text-[var(--text-3)]">
                              {relBadge}
                            </span>
                          )}
                        </div>
                        {metaLine && (
                          <div className="font-mono-num mt-0.5 truncate text-[length:var(--font-meta)] text-[var(--text-3)]">
                            {metaLine}
                          </div>
                        )}
                        {showTaskLabels && child.row?.task_label && (
                          <div className="mt-0.5 truncate text-[length:var(--font-meta)] text-[var(--text-3)]">
                            {child.row.task_label}
                          </div>
                        )}
                        {nestedCount > 0 && (
                          <div className="font-mono-num mt-1 inline-flex items-center gap-0.5 text-[length:var(--font-meta)] text-[var(--text-2)]">
                            <span>
                              +{nestedCount} nested {nestedCount === 1 ? "child" : "children"} · Open
                            </span>
                            <ChevronRight className="h-3 w-3" aria-hidden="true" />
                          </div>
                        )}
                      </div>

                      <div className="flex shrink-0 flex-col items-end gap-1">
                        <span className="font-mono-num text-[length:var(--font-meta)] text-[var(--text-1)]">
                          {formatTokens(child.stats.own_tokens)}
                        </span>
                        {hasChildCtx && (
                          <div className="flex items-center gap-1.5" title={childCtxTitle}>
                            {childCtx.ratio !== null && (
                              <div className="h-1.5 w-8 overflow-hidden rounded-full bg-[var(--bg-app)]">
                                <div
                                  className="h-full rounded-full"
                                  style={{
                                    width: `${Math.max(4, Math.min(100, Math.round(childCtx.ratio * 100)))}%`,
                                    backgroundColor:
                                      childCtx.severity === "error"
                                        ? "var(--state-error)"
                                        : childCtx.severity === "warn"
                                          ? "var(--state-warn)"
                                          : "#6b7d96",
                                  }}
                                />
                              </div>
                            )}
                            <span
                              className={`font-mono-num text-[length:var(--font-meta)] ${
                                childCtx.severity === "error"
                                  ? "text-[var(--state-error)]"
                                  : childCtx.severity === "warn"
                                    ? "text-[var(--state-warn)]"
                                    : "text-[var(--text-3)]"
                              }`}
                            >
                              {childCtx.label}
                            </span>
                          </div>
                        )}
                      </div>
                    </button>
                  );
                })}
              </div>
            )}
          </div>
        )}

        {tab === "evidence" && (
          <div className="flex flex-col gap-3">
            {row ? (
              <>
                <div className="rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-app)] p-2.5">
                  <div className="text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
                    Status Evidence
                  </div>
                  <p className="mt-1 break-words text-[length:var(--font-table)] text-[var(--text-1)]">
                    {row.evidence}
                  </p>
                </div>
                <dl className="grid grid-cols-[5.75rem_1fr] gap-y-2">
                  <DetailRow label="Public ID" value={row.id} mono />
                  <DetailRow label="Parent ID" value={row.parent_id} mono />
                  <DetailRow label="Root ID" value={row.root_id} mono />
                  <DetailRow
                    label="Cost Scope"
                    value={
                      row.cost_scope === "tree"
                        ? "tree (includes subagents)"
                        : row.cost_scope
                    }
                    mono
                  />
                  <DetailRow label="Source Path" value={row.path} mono />
                </dl>
              </>
            ) : (
              <p className="text-[var(--text-3)]">Folder/bundle aggregate node ({node.iid}).</p>
            )}
          </div>
        )}
      </div>
    </aside>
  );
}

function MetricCard({
  label,
  value,
  sub,
  valueTone = "default",
}: {
  label: string;
  value: string;
  sub?: string;
  valueTone?: "default" | "warn" | "error";
}) {
  const toneClass =
    valueTone === "error"
      ? "text-[var(--state-error)]"
      : valueTone === "warn"
        ? "text-[var(--state-warn)]"
        : "text-[var(--text-1)]";
  return (
    <div className="rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-raised)] px-2.5 py-1.5">
      <div className="truncate text-[length:var(--font-meta)] font-medium tracking-wider text-[var(--text-3)] uppercase">
        {label}
      </div>
      <div className={`font-mono-num text-[length:var(--font-heading)] font-semibold ${toneClass}`}>
        {value}
      </div>
      {sub && (
        <div className="font-mono-num truncate text-[length:var(--font-meta)] text-[var(--text-3)]" title={sub}>
          {sub}
        </div>
      )}
    </div>
  );
}

function SimpleTokenBar({ input, output }: { input: number; output: number }) {
  const total = Math.max(1, input + output);
  const segs = [
    { label: "Input", val: input, color: "#8496ad" },
    { label: "Output", val: output, color: "#5fd4b6" },
  ];
  return (
    <div className="flex flex-col gap-2">
      <div className="flex h-2 w-full overflow-hidden rounded-full bg-[var(--bg-raised)]">
        {segs.map(
          (s) =>
            s.val > 0 && (
              <div
                key={s.label}
                style={{ width: `${(s.val / total) * 100}%`, backgroundColor: s.color }}
                title={`${s.label}: ${formatExact(s.val)}`}
              />
            ),
        )}
      </div>
      <div className="flex flex-col gap-1 text-[length:var(--font-meta)]">
        {segs.map((s) => (
          <div key={s.label} className="flex items-center justify-between">
            <span className="flex items-center gap-1.5 text-[var(--text-2)]">
              <span className="h-2 w-2 rounded-[2px]" style={{ backgroundColor: s.color }} />
              {s.label}
            </span>
            <span className="font-mono-num text-[var(--text-1)]">
              {formatTokens(s.val)}{" "}
              <span className="text-[var(--text-3)]">{formatPercent(s.val / total, 0)}</span>
            </span>
          </div>
        ))}
        <div className="text-[length:var(--font-meta)] text-[var(--text-3)]">Cache split unavailable</div>
      </div>
    </div>
  );
}

function TokenBar({
  fresh,
  cacheRead,
  cacheWrite,
  output,
}: {
  fresh: number;
  cacheRead: number;
  cacheWrite: number;
  output: number;
}) {
  const total = Math.max(1, fresh + cacheRead + cacheWrite + output);
  const segs = [
    { label: "Fresh input", val: fresh, color: "#c3d0e0" },
    { label: "Cache read", val: cacheRead, color: "#53657d" },
    { label: "Cache write", val: cacheWrite, color: "#8496ad" },
    { label: "Output", val: output, color: "#5fd4b6" },
  ];
  return (
    <div className="flex flex-col gap-2">
      <div className="flex h-2 w-full overflow-hidden rounded-full bg-[var(--bg-raised)]">
        {segs.map(
          (s) =>
            s.val > 0 && (
              <div
                key={s.label}
                style={{ width: `${(s.val / total) * 100}%`, backgroundColor: s.color }}
                title={`${s.label}: ${formatExact(s.val)}`}
              />
            ),
        )}
      </div>
      <div className="flex flex-col gap-1 text-[length:var(--font-meta)]">
        {segs.map((s) => (
          <div key={s.label} className="flex items-center justify-between">
            <span className="flex items-center gap-1.5 text-[var(--text-2)]">
              <span className="h-2 w-2 rounded-[2px]" style={{ backgroundColor: s.color }} />
              {s.label}
            </span>
            <span className="font-mono-num text-[var(--text-1)]">
              {formatTokens(s.val)}{" "}
              <span className="text-[var(--text-3)]">{formatPercent(s.val / total, 0)}</span>
            </span>
          </div>
        ))}
      </div>
    </div>
  );
}

function DetailRow({
  label,
  value,
  mono,
}: {
  label: string;
  value: string | null | undefined;
  mono?: boolean;
}) {
  if (!value) return null;
  return (
    <>
      <dt className="text-[var(--text-3)]">{label}</dt>
      <dd
        className={`break-all text-[var(--text-1)] ${mono ? "font-mono-num text-[length:var(--font-meta)]" : ""}`}
      >
        {value}
      </dd>
    </>
  );
}
