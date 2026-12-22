export function formatTokens(n: number | null | undefined): string {
  if (n === null || n === undefined || !Number.isFinite(n) || n < 0) return "—";
  if (n >= 1_000_000_000) return `${(n / 1_000_000_000).toFixed(2)}B`;
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 10_000) return `${(n / 1_000).toFixed(0)}K`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return Math.round(n).toLocaleString("en-US");
}

export function formatExact(n: number | null | undefined): string {
  if (n === null || n === undefined || !Number.isFinite(n) || n < 0) return "—";
  return Math.round(n).toLocaleString("en-US");
}

export function formatUsd(usd: number | null | undefined): string {
  if (usd === null || usd === undefined || !Number.isFinite(usd) || usd < 0) return "—";
  if (usd >= 100) return `$${usd.toFixed(0)}`;
  if (usd >= 1) return `$${usd.toFixed(2)}`;
  if (usd >= 0.01) return `$${usd.toFixed(3)}`;
  if (usd > 0) return `$${usd.toFixed(4)}`;
  return "$0.00";
}

export function formatPercent(frac: number | null | undefined, digits = 0): string {
  if (frac === null || frac === undefined || !Number.isFinite(frac)) return "—";
  return `${(frac * 100).toFixed(digits)}%`;
}

export function formatBurnRate(tokensPerMin: number | null | undefined): string {
  if (
    tokensPerMin === null ||
    tokensPerMin === undefined ||
    !Number.isFinite(tokensPerMin) ||
    tokensPerMin <= 0
  ) {
    return "—";
  }
  return `${formatTokens(Math.round(tokensPerMin))}/min`;
}

export function formatRelative(epochSec: number | null | undefined, nowSec: number): string {
  if (
    epochSec === null ||
    epochSec === undefined ||
    !Number.isFinite(epochSec) ||
    !Number.isFinite(nowSec)
  ) {
    return "—";
  }
  const diff = Math.max(0, Math.round(nowSec - epochSec));
  if (diff < 60) return `${diff}s`;
  if (diff < 3600) return `${Math.floor(diff / 60)}m`;
  if (diff < 86_400) return `${Math.floor(diff / 3600)}h`;
  return `${Math.floor(diff / 86_400)}d`;
}

/** Age of the stored price catalog, given in (fractional) days. */
export function formatCatalogAge(days: number): string {
  const hours = Math.floor(Math.max(0, days) * 24);
  if (hours < 1) return "just now";
  if (hours < 24) return `${hours} ${hours === 1 ? "hour" : "hours"} ago`;
  const whole = Math.floor(hours / 24);
  return `${whole} ${whole === 1 ? "day" : "days"} ago`;
}

export function formatDuration(
  startSec: number | null | undefined,
  endSec: number | null | undefined,
): string {
  if (
    startSec === null ||
    startSec === undefined ||
    endSec === null ||
    endSec === undefined ||
    !Number.isFinite(startSec) ||
    !Number.isFinite(endSec)
  ) {
    return "—";
  }
  const secs = Math.max(0, Math.round(endSec - startSec));
  if (secs < 60) return `${secs}s`;
  const mins = Math.floor(secs / 60);
  if (mins < 60) return `${mins}m`;
  const hrs = Math.floor(mins / 60);
  const remMins = mins % 60;
  if (hrs < 24) return remMins > 0 ? `${hrs}h ${remMins}m` : `${hrs}h`;
  const days = Math.floor(hrs / 24);
  const remHrs = hrs % 24;
  return remHrs > 0 ? `${days}d ${remHrs}h` : `${days}d`;
}

export function formatClock(epochSec: number | null | undefined): string {
  if (epochSec === null || epochSec === undefined || !Number.isFinite(epochSec)) return "—";
  return new Date(epochSec * 1000).toLocaleTimeString("en-GB", {
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
}

export function formatDateTime(epochSec: number | null | undefined): string {
  if (epochSec === null || epochSec === undefined || !Number.isFinite(epochSec)) return "—";
  return new Date(epochSec * 1000).toLocaleString("en-GB", {
    month: "short",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

export function formatContext(
  tokens: number | null | undefined,
  limit: number | null | undefined,
): {
  label: string;
  ratio: number | null;
  severity: "normal" | "warn" | "error";
} {
  if (tokens === null || tokens === undefined || !Number.isFinite(tokens) || tokens < 0) {
    return { label: "—", ratio: null, severity: "normal" };
  }
  if (limit !== null && limit !== undefined && Number.isFinite(limit) && limit > 0) {
    const ratio = Math.min(1, Math.max(0, tokens / limit));
    const pct = Math.round(ratio * 100);
    const severity = ratio >= 0.95 ? "error" : ratio >= 0.8 ? "warn" : "normal";
    return { label: `${pct}%`, ratio, severity };
  }
  return { label: formatTokens(tokens), ratio: null, severity: "normal" };
}

export function displayTitle(
  title: string | null | undefined,
  agentName: string | null | undefined,
  taskLabel: string | null | undefined,
  id: string,
  opts?: { showTaskLabels?: boolean },
): string {
  const showTaskLabels = opts?.showTaskLabels ?? true;
  if (title && title.trim()) return title.trim();
  if (agentName && agentName.trim()) return agentName.trim();
  if (showTaskLabels && taskLabel && taskLabel.trim()) return taskLabel.trim();
  const tail = id.split(":").pop() ?? id;
  return tail.length > 24 ? `${tail.slice(0, 20)}…` : tail;
}

export const DEFAULT_CUSTOM_PERIOD_HOURS = 4;
export const MAX_CUSTOM_PERIOD_HOURS = 8_760;

export function normalizeCustomHours(hours: number | null | undefined): number {
  if (hours === null || hours === undefined || !Number.isFinite(hours)) {
    return DEFAULT_CUSTOM_PERIOD_HOURS;
  }
  return Math.max(1, Math.min(MAX_CUSTOM_PERIOD_HOURS, Math.trunc(hours)));
}

export function formatPeriodLabel(
  period: "live" | "1h" | "24h" | "7d" | "custom" | "all",
  customHours?: number | null,
): string {
  switch (period) {
    case "live":
      return "Running & open";
    case "1h":
      return "Last hour";
    case "24h":
      return "Last 24 hours";
    case "7d":
      return "Last 7 days";
    case "custom": {
      const h = normalizeCustomHours(customHours);
      return h === 1 ? "Last 1 hour" : `Last ${h} hours`;
    }
    case "all":
      return "All time";
  }
}

/**
 * A user-name segment after `Users`/`home`: every character except separators
 * (`\`, `/`), line breaks and the reserved characters `"<>|*?:` — so apostrophes (`O'Connor`),
 * several spaces (`Max von der Name`) and Unicode belong to the name. Followed by a separator,
 * the whole segment up to it is replaced; at the end of the message or before a delimiter
 * everything up to there is replaced. Over-redaction of following words is accepted, a leaked
 * part of a name is not.
 */
const USER = String.raw`[^\\/\r\n"<>|*?:]+`;
const SEP = String.raw`[\\/]+`;

/**
 * Home directory patterns, most specific first. `\` and `/` are interchangeable, `Users` and
 * `home` match in any case, user names may be Unicode.
 */
const HOME_PATH_PATTERNS: readonly RegExp[] = [
  // Windows drive home, optionally verbatim/device prefixed: `C:\Users\<u>`, `\\?\C:\Users\<u>`.
  new RegExp(String.raw`(?:[\\/]{2}[?.][\\/])?[A-Za-z]:${SEP}users${SEP}${USER}`, "giu"),
  // WSL view of a Windows home: `/mnt/c/Users/<u>`.
  new RegExp(String.raw`[\\/]mnt${SEP}[A-Za-z]${SEP}users${SEP}${USER}`, "giu"),
  // Unix homes: `/home/<u>`, `/Users/<u>`.
  new RegExp(String.raw`[\\/](?:home|users)${SEP}${USER}`, "giu"),
];

/** Replace every home directory (and with it the user name) in `text` with `~`. */
export function redactHomePaths(text: string): string {
  return HOME_PATH_PATTERNS.reduce((out, pattern) => out.replace(pattern, "~"), text);
}

/**
 * The single sanitizer for error messages shown in the UI: drops a leading `Error:`,
 * redacts home paths and user names (`\` and `/`, any case of `Users`/`home`, Unicode names,
 * Windows drive, verbatim and WSL forms) and caps the length.
 */
export function sanitizeErrorMessage(raw: unknown): string {
  const text = raw instanceof Error ? raw.message : String(raw ?? "Unknown error");
  const cleaned = redactHomePaths(text.replace(/^Error:\s*/i, "")).trim();
  return cleaned.length > 240 ? `${cleaned.slice(0, 237)}…` : cleaned || "Unexpected error";
}

export const SOURCE_ORDER: readonly string[] = [
  "Hermes",
  "Codex",
  "Claude Code",
  "Grok",
  "T3 Code",
  "OpenCode",
  "Gemini CLI",
  "Cursor",
  "Cline",
  "Roo Code",
  "Aider",
  "Copilot CLI",
  "Antigravity",
];

export const DEFAULT_SOURCE_COLORS: Record<string, string> = {
  Hermes: "#4fc3e8",
  Codex: "#7a8cf5",
  "Claude Code": "#e8875a",
  Grok: "#c08cf0",
  "T3 Code": "#ee82b4",
  OpenCode: "#58d19e",
  "Gemini CLI": "#5ba4f5",
  Cursor: "#9fb5d1",
  Cline: "#e8a85a",
  "Roo Code": "#d978a6",
  Aider: "#8cd47e",
  "Copilot CLI": "#7cc6e8",
  Antigravity: "#a3e635",
};
