import { ChevronDown, ChevronRight } from "lucide-react";
import { useMemo } from "react";
import { DEFAULT_SOURCE_COLORS, displayTitle, formatTokens } from "../lib/format";
import { effectiveUiScale } from "../lib/scale";
import type { TreeNode } from "../lib/types";
import { StatusGlyph } from "./StatusGlyph";

export interface TimelineProps {
  tree: TreeNode[];
  nowSec: number;
  windowSecs: number;
  open: boolean;
  maxBodyHeight?: number;
  mainWidth?: number;
  uiScale?: number;
  showTaskLabels?: boolean;
  onToggleOpen: () => void;
  onWindowChange: (secs: number) => void;
  selectedIid: string | null;
  onSelect: (iid: string) => void;
  sourceColors: Record<string, string>;
}

interface TimelineEntry {
  node: TreeNode;
  start: number;
  end: number;
  source: string;
  color: string;
  notches: number[];
  subagentSpans: { start: number; end: number }[];
}

export interface TimelineTick {
  pct: number;
  label: string;
  anchor: "left" | "center";
}

const WINDOWS = [
  { secs: 3_600, label: "1h" },
  { secs: 21_600, label: "6h" },
  { secs: 86_400, label: "24h" },
] as const;

function formatHm(epochSec: number): string {
  return new Date(epochSec * 1000).toLocaleTimeString("en-GB", {
    hour: "2-digit",
    minute: "2-digit",
  });
}

function windowLabelFor(secs: number): string {
  return WINDOWS.find((w) => w.secs === secs)?.label ?? `${Math.round(secs / 3600)}h`;
}

/**
 * Computes responsive title column width (px) so narrow containers still leave
 * usable horizontal space for the time axis.
 */
export function computeTimelineTitleWidth(mainWidth: number, uiScale: number): number {
  const s = effectiveUiScale(uiScale);
  const minW = Math.round(132 * Math.min(s, 1.2));
  const maxW = Math.round(210 * s);
  const proportional = Math.round(mainWidth * 0.25);
  return Math.max(minW, Math.min(maxW, proportional));
}

/**
 * Collision-free axis tick generator.
 * Always reserves space for the right-aligned "now" label, then thins intermediate
 * ticks first, falling back to start+now, and finally to only "now" (while keeping
 * the full accessible time range in aria-label).
 */
export function computeTimelineTicks(params: {
  winStart: number;
  windowSecs: number;
  axisWidthPx: number;
  uiScale: number;
}): { ticks: TimelineTick[]; rangeAriaLabel: string } {
  const { winStart, windowSecs, axisWidthPx, uiScale } = params;
  const s = effectiveUiScale(uiScale);
  const startLabel = formatHm(winStart);
  const rangeAriaLabel = `Timeline axis from ${startLabel} to now (${windowLabelFor(windowSecs)} window)`;

  const labelPx = Math.ceil(42 * s);
  const gapPx = Math.ceil(14 * s);
  const nowReservePx = Math.ceil(40 * s);
  const usablePx = axisWidthPx - nowReservePx;

  // Extremely narrow axis: show only "now" and expose full range via aria-label
  if (usablePx < labelPx + 4) {
    return { ticks: [], rangeAriaLabel };
  }

  // Only room for start tick + "now"
  if (usablePx < labelPx * 2 + gapPx) {
    return {
      ticks: [{ pct: 0, label: startLabel, anchor: "left" }],
      rangeAriaLabel,
    };
  }

  // Determine how many evenly spaced candidate ticks can fit without overlapping
  const maxIntervals = Math.min(5, Math.max(2, Math.floor((usablePx + gapPx) / (labelPx + gapPx))));
  const ticks: TimelineTick[] = [];
  let prevRightPx = -Infinity;

  for (let i = 0; i < maxIntervals; i++) {
    const frac = i / maxIntervals;
    const xPx = frac * axisWidthPx;
    const leftEdge = i === 0 ? 0 : xPx - labelPx / 2;
    const rightEdge = i === 0 ? labelPx : xPx + labelPx / 2;

    if (leftEdge < prevRightPx + gapPx) continue;
    if (rightEdge > axisWidthPx - nowReservePx - gapPx / 2) continue;

    ticks.push({
      pct: frac * 100,
      label: formatHm(winStart + windowSecs * frac),
      anchor: i === 0 ? "left" : "center",
    });
    prevRightPx = rightEdge;
  }

  return { ticks, rangeAriaLabel };
}

function collectRoots(nodes: TreeNode[]): TreeNode[] {
  const out: TreeNode[] = [];
  for (const n of nodes) {
    if (n.kind === "group" || n.kind === "project" || n.kind === "profile") {
      out.push(...collectRoots(n.children));
    } else {
      out.push(n);
    }
  }
  return out;
}

export function Timeline({
  tree,
  nowSec,
  windowSecs,
  open,
  maxBodyHeight = 196,
  mainWidth = 900,
  uiScale = 1.0,
  showTaskLabels = true,
  onToggleOpen,
  onWindowChange,
  selectedIid,
  onSelect,
  sourceColors,
}: TimelineProps) {
  const winStart = nowSec - windowSecs;
  const anyRunning = useMemo(
    () => tree.some((n) => n.stats.active > 0 || n.stats.live > 0),
    [tree],
  );

  const { entries, totalInWindow } = useMemo(() => {
    const roots = collectRoots(tree);
    if (!open) {
      let count = 0;
      for (const node of roots) {
        const earliest = node.stats.earliest ?? node.row?.started_at ?? node.row?.updated_at;
        const isActive = node.stats.active > 0 || node.row?.status === "active";
        const latest = isActive
          ? nowSec
          : (node.stats.latest ?? node.row?.ended_at ?? node.row?.updated_at);
        if (earliest === null || earliest === undefined || latest === null || latest === undefined) {
          continue;
        }
        if (latest < winStart || earliest > nowSec) continue;
        count += 1;
      }
      return { entries: [] as TimelineEntry[], totalInWindow: count };
    }

    const candidates: {
      node: TreeNode;
      earliest: number;
      latest: number;
      isActive: boolean;
    }[] = [];

    for (const node of roots) {
      const earliest = node.stats.earliest ?? node.row?.started_at ?? node.row?.updated_at;
      const isActive = node.stats.active > 0 || node.row?.status === "active";
      const latest = isActive
        ? nowSec
        : (node.stats.latest ?? node.row?.ended_at ?? node.row?.updated_at);
      if (earliest === null || earliest === undefined || latest === null || latest === undefined) {
        continue;
      }
      if (latest < winStart || earliest > nowSec) continue;
      candidates.push({ node, earliest, latest, isActive });
    }

    const total = candidates.length;
    candidates.sort((a, b) => {
      if (a.isActive !== b.isActive) return a.isActive ? -1 : 1;
      if (a.latest !== b.latest) return b.latest - a.latest;
      return a.node.iid.localeCompare(b.node.iid);
    });

    const items: TimelineEntry[] = [];
    for (const { node, earliest, latest } of candidates.slice(0, 60)) {
      const source = node.row?.source ?? node.children[0]?.row?.source ?? "Unknown";
      const color = sourceColors[source] ?? DEFAULT_SOURCE_COLORS[source] ?? "#8e9db2";

      const notches: number[] = [];
      const subagentSpans: { start: number; end: number }[] = [];
      const pushSubSpan = (sub: TreeNode) => {
        const s0 = sub.stats.earliest ?? sub.row?.started_at ?? sub.row?.updated_at;
        const s1 =
          sub.stats.active > 0
            ? nowSec
            : (sub.stats.latest ?? sub.row?.ended_at ?? sub.row?.updated_at);
        if (s0 !== null && s0 !== undefined && s1 !== null && s1 !== undefined) {
          const spanEnd = Math.max(s0 + 30, s1);
          if (spanEnd >= winStart && s0 <= nowSec) {
            subagentSpans.push({ start: s0, end: spanEnd });
          }
        }
      };

      if (node.kind === "chain") {
        for (let i = 1; i < node.children.length; i++) {
          const segStart = node.children[i].row?.started_at ?? node.children[i].row?.updated_at;
          if (segStart !== null && segStart !== undefined && segStart >= winStart && segStart <= nowSec) {
            notches.push(segStart);
          }
        }
        for (const seg of node.children) {
          for (const sub of seg.children) {
            pushSubSpan(sub);
          }
        }
      } else if (node.kind === "session") {
        for (const sub of node.children) {
          pushSubSpan(sub);
        }
      }

      items.push({
        node,
        start: earliest,
        end: Math.max(earliest + Math.max(60, windowSecs * 0.006), latest),
        source,
        color,
        notches,
        subagentSpans,
      });
    }
    return { entries: items, totalInWindow: total };
  }, [open, tree, nowSec, winStart, windowSecs, sourceColors]);

  const toPct = (ts: number) => Math.max(0, Math.min(100, ((ts - winStart) / windowSecs) * 100));

  const titleColPx = computeTimelineTitleWidth(mainWidth, uiScale);
  const axisWidthPx = Math.max(48, mainWidth - titleColPx - 36);
  const gridCols = `${titleColPx}px 1fr`;

  const { ticks, rangeAriaLabel } = useMemo(
    () =>
      open
        ? computeTimelineTicks({ winStart, windowSecs, axisWidthPx, uiScale })
        : { ticks: [], rangeAriaLabel: "" },
    [open, winStart, windowSecs, axisWidthPx, uiScale],
  );

  return (
    <section
      aria-label="Session timeline"
      className="flex shrink-0 flex-col border-t border-[var(--border-subtle)] bg-[var(--bg-panel)] select-none"
    >
      {/* Header */}
      <div className="flex min-h-[2rem] items-center justify-between gap-2 px-3 py-1">
        <button
          type="button"
          onClick={onToggleOpen}
          aria-expanded={open}
          className="flex min-h-[24px] min-w-0 items-center gap-1.5 text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-2)] uppercase hover:text-[var(--text-1)]"
        >
          {open ? (
            <ChevronDown className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          ) : (
            <ChevronRight className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          )}
          <span className="shrink-0">Timeline</span>
          <span className="font-mono-num truncate font-normal text-[var(--text-3)] normal-case">
            {open && totalInWindow > 60
              ? `· showing 60 of ${totalInWindow} sessions (${windowLabelFor(windowSecs)})`
              : `· ${totalInWindow} ${totalInWindow === 1 ? "session" : "sessions"} (${windowLabelFor(windowSecs)})`}
          </span>
        </button>

        <div
          role="group"
          aria-label="Timeline window"
          className="flex shrink-0 overflow-hidden rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-app)]"
        >
          {WINDOWS.map((w) => (
            <button
              key={w.secs}
              type="button"
              aria-pressed={windowSecs === w.secs}
              onClick={() => onWindowChange(w.secs)}
              className={`min-h-[24px] px-2 py-0.5 text-[length:var(--font-meta)] transition-colors ${
                windowSecs === w.secs
                  ? "bg-[var(--bg-selected)] font-medium text-[var(--text-1)]"
                  : "text-[var(--text-3)] hover:bg-[var(--bg-raised)] hover:text-[var(--text-1)]"
              }`}
            >
              {w.label}
            </button>
          ))}
        </div>
      </div>

      {open && (
        <div
          style={{ maxHeight: `${maxBodyHeight}px` }}
          className="flex flex-col overflow-y-auto border-t border-[var(--border-subtle)] bg-[var(--bg-app)]"
        >
          {/* Time axis (header & rows share exact gridTemplateColumns) */}
          <div
            style={{ gridTemplateColumns: gridCols }}
            className="sticky top-0 z-10 grid min-h-[22px] items-center border-b border-[var(--border-subtle)] bg-[var(--bg-app)] px-3 text-[length:var(--font-axis)] text-[var(--text-3)]"
          >
            <div />
            <div className="relative h-full" aria-label={rangeAriaLabel}>
              {ticks.map((t, i) => (
                <span
                  key={`${i}-${t.label}`}
                  data-testid="timeline-tick"
                  className={`font-mono-num whitespace-nowrap absolute top-0.5 ${
                    t.anchor === "left" ? "" : "-translate-x-1/2"
                  }`}
                  style={{ left: `${t.pct}%` }}
                >
                  {t.label}
                </span>
              ))}
              <span
                className={`font-mono-num whitespace-nowrap absolute right-0 top-0.5 ${
                  anyRunning ? "text-[var(--state-running)]" : "text-[var(--text-3)]"
                }`}
              >
                now
              </span>
            </div>
          </div>

          {entries.length === 0 ? (
            <div className="px-3 py-4 text-center text-[length:var(--font-meta)] text-[var(--text-3)]">
              No sessions active within the last {windowLabelFor(windowSecs)} window.
            </div>
          ) : (
            <div className="relative flex flex-col py-1">
              {entries.map((entry) => {
                const rawLeft = toPct(entry.start);
                const right = toPct(entry.end);
                const width = Math.min(100, Math.max(0.6, right - rawLeft));
                const left = Math.min(rawLeft, 100 - width);
                const selected = selectedIid === entry.node.iid;
                const label =
                  entry.node.kind === "bundle"
                    ? `Cron · ${entry.node.children.length} runs`
                    : (entry.node.title ??
                      displayTitle(
                        entry.node.row?.title,
                        entry.node.row?.agent_name,
                        entry.node.row?.task_label,
                        entry.node.key,
                        { showTaskLabels },
                      ));
                const subtreeText = formatTokens(entry.node.stats.subtree_tokens);
                const tooltip = `${label} (${entry.source}) · Subtree tokens: ${subtreeText}`;

                return (
                  <button
                    key={entry.node.iid}
                    type="button"
                    aria-pressed={selected}
                    onClick={() => onSelect(entry.node.iid)}
                    title={tooltip}
                    style={{ gridTemplateColumns: gridCols }}
                    className={`grid min-h-[26px] items-center px-3 text-left transition-colors ${
                      selected ? "bg-[var(--bg-selected)]" : "hover:bg-[var(--bg-raised)]"
                    }`}
                  >
                    <div className="flex min-w-0 items-center gap-1.5 pr-2">
                      <StatusGlyph
                        status={
                          entry.node.stats.active > 0
                            ? "active"
                            : (entry.node.row?.status ?? "idle")
                        }
                        live={entry.node.stats.live > 0 || entry.node.row?.live}
                        bundle={entry.node.kind === "bundle"}
                        size={11}
                      />
                      <span className="truncate text-[length:var(--font-meta)] text-[var(--text-2)]">
                        {label}
                      </span>
                    </div>

                    <div className="relative h-full">
                      {/* Now line */}
                      <span
                        className="pointer-events-none absolute bottom-0 right-0 top-0 w-[1px]"
                        style={{
                          backgroundColor: anyRunning
                            ? "rgba(95,212,182,0.5)"
                            : "rgba(100,119,148,0.6)",
                        }}
                      />
                      {/* Main bar */}
                      <div
                        className="absolute top-[8px] h-[7px] rounded-[2px]"
                        style={{
                          left: `${left}%`,
                          width: `${width}%`,
                          backgroundColor: entry.color,
                        }}
                      />
                      {/* Segment notches */}
                      {entry.notches.map((ts, i) => (
                        <span
                          key={i}
                          className="absolute top-[7px] h-[9px] w-[1.5px] bg-[var(--bg-app)]"
                          style={{ left: `${toPct(ts)}%` }}
                        />
                      ))}
                      {/* Subagent ticks underneath */}
                      {entry.subagentSpans.map((sp, i) => {
                        const rawSl = toPct(sp.start);
                        const sw = Math.min(100, Math.max(0.4, toPct(sp.end) - rawSl));
                        const sl = Math.min(rawSl, 100 - sw);
                        return (
                          <div
                            key={i}
                            className="absolute top-[17px] h-[2px] rounded-full opacity-80"
                            style={{
                              left: `${sl}%`,
                              width: `${sw}%`,
                              backgroundColor: entry.color,
                            }}
                          />
                        );
                      })}
                    </div>
                  </button>
                );
              })}
            </div>
          )}
        </div>
      )}
    </section>
  );
}
