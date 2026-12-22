import { formatPercent, formatTokens, formatUsd } from "../lib/format";
import type { CostSummary, TokenBreakdown } from "../lib/types";

interface SummaryRowProps {
  filteredCount?: number;
  filteredSubagents?: number;
  breakdown: TokenBreakdown;
  costSummary: CostSummary;
  estimatedCostUsd: number | null;
  hourlyTokens: number[];
  bucketCoverage: [number, number];
  anyRunning: boolean;
  showSparkline?: boolean;
}

/**
 * Single primary KPI strip for the current filtered Sessions view:
 * - Matches, Total Tokens (with coverage), Recorded Cost (with deduplicated row count)
 * - Running stays exclusively in the global Topbar so snapshot vs. filtered scopes never mix
 * - Input / Unclassified / Cache / Output remain visible as a secondary breakdown
 * - 24h hourly trend never fabricates bars when no 24h bucket activity exists
 */
export function SummaryRow({
  filteredCount,
  filteredSubagents = 0,
  breakdown,
  costSummary,
  estimatedCostUsd,
  hourlyTokens,
  bucketCoverage,
  anyRunning,
  showSparkline = true,
}: SummaryRowProps) {
  const cacheTotal = breakdown.cache_read + breakdown.cache_write;
  const hasCacheSplit = breakdown.cache_measurable > 0;
  const hasUnclassified = breakdown.unclassified_input > 0;
  const maxHourlyVal = hourlyTokens.reduce((m, v) => (v > m ? v : m), 0);
  const [withBuckets, totalRows] = bucketCoverage;

  const matchCount = filteredCount ?? breakdown.count;
  const costCoverageShort =
    costSummary.total_rows > 0
      ? `${costSummary.rows_with_cost} of ${costSummary.total_rows} rows contribute`
      : undefined;
  const costTitle = [
    costSummary.total_rows > 0
      ? `${costSummary.rows_with_cost} of ${costSummary.total_rows} rows contribute after deduplication (not guaranteed full cost coverage).`
      : null,
    estimatedCostUsd !== null
      ? `OpenRouter comparison estimate: ${formatUsd(estimatedCostUsd)}`
      : null,
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div className="flex shrink-0 flex-col gap-1 border-b border-[var(--border-subtle)] bg-[var(--bg-panel)] px-3 py-2 select-none">
      {/* Primary KPI row + 24h trend */}
      <div className="flex items-center justify-between gap-4">
        <div className="flex min-w-0 flex-wrap items-center gap-x-6 gap-y-1.5">
          <KpiBlock
            label="Matches"
            value={matchCount.toLocaleString("en-US")}
            sub={
              filteredSubagents > 0
                ? `incl. ${filteredSubagents} ${filteredSubagents === 1 ? "subagent" : "subagents"}`
                : matchCount === 1
                  ? "session"
                  : "sessions"
            }
          />
          <KpiBlock
            label="Total Tokens"
            value={formatTokens(breakdown.measurable > 0 ? breakdown.total : null)}
            sub={
              breakdown.count > 0
                ? `${breakdown.measurable} of ${breakdown.count} measured`
                : undefined
            }
          />
          <KpiBlock
            label="Recorded Cost"
            value={formatUsd(costSummary.total_usd)}
            sub={costCoverageShort}
            title={costTitle || undefined}
          />
        </div>

        {/* 24h trend of selected sessions (container-gated, never invents bars for zero activity) */}
        {showSparkline && (
          <div className="flex min-w-[13.125rem] max-w-[22.5rem] flex-1 flex-col gap-1">
            <div
              className="flex items-center justify-between gap-2 text-[length:var(--font-meta)] tracking-wider text-[var(--text-3)] uppercase"
              title="24-hour token activity trend for the currently selected sessions"
            >
              <span className="shrink-0 whitespace-nowrap">24h · selected</span>
              <span className="font-mono-num shrink-0 whitespace-nowrap">
                {withBuckets}/{totalRows} buckets
              </span>
            </div>
            {maxHourlyVal === 0 ? (
              <div className="flex h-6 items-center border-b border-[var(--border-subtle)] text-[length:var(--font-meta)] text-[var(--text-3)]">
                No 24h bucket activity recorded
              </div>
            ) : (
              <div className="flex h-6 items-end gap-[2px] border-b border-[var(--border-subtle)] pb-[1px]">
                {hourlyTokens.map((val, idx) => {
                  const isCurrent = idx === hourlyTokens.length - 1;
                  const heightPct = val > 0 ? Math.max(12, Math.round((val / maxHourlyVal) * 100)) : 0;
                  const hoursAgo = hourlyTokens.length - 1 - idx;
                  const tip =
                    hoursAgo === 0
                      ? `Current hour: ${formatTokens(val)} tokens`
                      : `${hoursAgo}h ago: ${formatTokens(val)} tokens`;
                  return (
                    <div key={idx} title={tip} className="flex h-full flex-1 items-end">
                      {val > 0 && (
                        <div
                          className="w-full rounded-t-[1px] transition-all"
                          style={{
                            height: `${heightPct}%`,
                            backgroundColor:
                              isCurrent && anyRunning ? "var(--state-running)" : "#6b7d96",
                          }}
                        />
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        )}
      </div>

      {/* Secondary additive token breakdown (explains Total Tokens cleanly) */}
      <div
        aria-label="Token breakdown"
        className="flex flex-wrap items-center gap-x-4 gap-y-0.5 text-[length:var(--font-meta)] text-[var(--text-3)]"
      >
        <span>
          <span className="text-[var(--text-3)]">{hasCacheSplit ? "Fresh Input" : "Input"}: </span>
          <span className="font-mono-num text-[var(--text-2)]">
            {formatTokens(
              hasCacheSplit
                ? breakdown.fresh_input
                : breakdown.measurable > 0
                  ? breakdown.unclassified_input
                  : null,
            )}
          </span>
        </span>
        {hasCacheSplit && hasUnclassified && (
          <span title="Input tokens from sessions without cache read/write breakdown">
            <span className="text-[var(--text-3)]">Unclassified Input: </span>
            <span className="font-mono-num text-[var(--text-2)]">
              {formatTokens(breakdown.unclassified_input)}
            </span>
          </span>
        )}
        <span>
          <span className="text-[var(--text-3)]">Cache: </span>
          <span className="font-mono-num text-[var(--text-2)]">
            {formatTokens(hasCacheSplit ? cacheTotal : null)}
          </span>
          {hasCacheSplit && breakdown.cache_fraction !== null && (
            <span className="font-mono-num text-[var(--text-3)]">
              {" "}
              ({formatPercent(breakdown.cache_fraction, 0)})
            </span>
          )}
        </span>
        <span>
          <span className="text-[var(--text-3)]">Output: </span>
          <span className="font-mono-num text-[var(--text-2)]">
            {formatTokens(breakdown.measurable > 0 ? breakdown.output : null)}
          </span>
        </span>
      </div>
    </div>
  );
}

function KpiBlock({
  label,
  value,
  sub,
  title,
}: {
  label: string;
  value: string;
  sub?: string;
  title?: string;
}) {
  return (
    <div className="flex flex-col" title={title}>
      <span className="text-[length:var(--font-meta)] font-medium tracking-wider text-[var(--text-3)] uppercase">
        {label}
      </span>
      <div className="flex items-baseline gap-1.5">
        <span className="font-mono-num text-[length:var(--font-heading)] font-semibold text-[var(--text-1)]">
          {value}
        </span>
        {sub && <span className="font-mono-num text-[length:var(--font-meta)] text-[var(--text-3)]">{sub}</span>}
      </div>
    </div>
  );
}
