import { countedRows, crossProjectWraps, ownTotal } from "./accounting";
import { DEFAULT_SOURCE_COLORS } from "./format";
import type {
  CustomLocationsInfo,
  FacetEntry,
  LocationChange,
  LocationOrigin,
  LocationReport,
  LocationRole,
  LocationStatus,
  ModelUsage,
  NodeStats,
  ProjectSummary,
  Session,
  SourceHealth,
  StoreReport,
  StoreStatus,
  TokenBreakdown,
  TreeNode,
  PathRef,
  UsageBucket,
  ViewPayload,
} from "./types";

/**
 * Strictly synthetic preview payload used ONLY in unit tests and non-Tauri browser preview.
 * The app shows a "SYNTHETIC PREVIEW MODE" banner and StatusBar displays a "SYNTHETIC PREVIEW"
 * badge. In the default and review scenarios every title also begins with "Synthetic:"; the
 * showcase scenario (documentation screenshots) uses plain titles, has no banner and is marked by
 * the badge, its `syn-` session IDs and its `/synthetic/` paths.
 *
 * Every aggregate (breakdown, facets, projects, costs, hourly/daily/heatmap series, tree stats,
 * source health) is DERIVED from the handful of synthetic sessions below with the same rules the
 * Rust core uses, so all numbers stay mutually consistent. No real user data is involved.
 */

const BUCKET_SECONDS = 300;
const HOUR = 3_600;
const DAY = 86_400;

// --- Synthetic search locations and stores (Sources view; no real paths) -------------------------

const DEFAULT_ORIGIN: LocationOrigin = { kind: "default" };
const PLATFORM_ORIGIN: LocationOrigin = { kind: "platform_default" };
const env = (name: string): LocationOrigin => ({ kind: "env", name });
const custom = (): LocationOrigin => ({ kind: "custom" });
const home = (rel: string): PathRef => ({ kind: "home", rel });
const external = (path: string): PathRef => ({ kind: "external", path });
const loc = (
  path: PathRef,
  origin: LocationOrigin,
  role: LocationRole,
  status: LocationStatus,
): LocationReport => ({ path, origin, role, status });
const store = (
  path: PathRef,
  origin: LocationOrigin,
  status: StoreStatus,
  note: string | null = null,
): StoreReport => ({ path, origin, status, note });

// --- Synthetic custom locations (mirrors the backend role table, no real paths) ----------------

/** Adapter IDs of the preview sources (as reported by the backend). */
const ADAPTER_IDS: Record<string, string> = {
  Hermes: "hermes",
  Codex: "codex",
  "Claude Code": "claude-code",
  OpenCode: "opencode",
  "Gemini CLI": "gemini-cli",
  Cursor: "cursor",
  Cline: "cline",
  Aider: "aider",
  "Copilot CLI": "copilot-cli",
  Grok: "grok",
  "T3 Code": "t3-code",
  "Roo Code": "roo-code",
  Antigravity: "antigravity",
};

/**
 * Same roles, same order as `CUSTOM_LOCATION_ROLES` in
 * `crates/convoylens-adapters/src/locations.rs` (mirrored by `test/CustomRolesMirror.test.tsx`).
 * Adapters with an environment variable read a custom location like that variable.
 */
export const CUSTOM_ROLES: Record<string, LocationRole[]> = {
  "claude-code": ["agent_root"],
  codex: ["agent_root", "sqlite_dir"],
  grok: ["agent_root"],
  "copilot-cli": ["agent_root"],
  aider: ["analytics_file"],
  hermes: ["agent_root"],
  "t3-code": ["data_root"],
  opencode: ["data_root", "sqlite_file"],
  "gemini-cli": ["data_root"],
  antigravity: ["data_root"],
  cursor: ["editor_user_root"],
  cline: ["agent_root", "data_root", "sqlite_dir", "editor_user_root"],
  "roo-code": ["data_root", "editor_user_root"],
};

const CUSTOM_HERMES = "/synthetic/hermes-profile-archive";
const CUSTOM_OPENCODE_DATA = "/synthetic/opencode-data";
const CUSTOM_OPENCODE_DB = "/synthetic/opencode-copy/opencode.db";
const CUSTOM_GEMINI =
  "/synthetic/volumes/shared-workstation-archive/team-agent-data/projects/long-running-experiments/gemini-cli/tmp-2026";
const CUSTOM_CLINE = "/synthetic/cline-portable/data";

const CUSTOM_ENTRIES: Record<string, { path: string; role: LocationRole }[]> = {
  hermes: [{ path: CUSTOM_HERMES, role: "agent_root" }],
  opencode: [
    { path: CUSTOM_OPENCODE_DATA, role: "data_root" },
    { path: CUSTOM_OPENCODE_DB, role: "sqlite_file" },
  ],
  "gemini-cli": [{ path: CUSTOM_GEMINI, role: "data_root" }],
  cline: [{ path: CUSTOM_CLINE, role: "data_root" }],
};

/** Memory-mode notice, same form as the backend (conflict at start, adapter name only). */
export const SYNTHETIC_MEMORY_NOTICE =
  "The data folder overlaps a custom location of Hermes. Remove it from settings.json or set CONVOYLENS_DATA_DIR.";

/** What `Add location…` answers in the browser preview (no dialog, nothing is stored). */
export const SYNTHETIC_PREVIEW_ADD_REJECTION: LocationChange = {
  status: "rejected",
  reason: "overlaps the ConvoyLens data folder (synthetic preview)",
};

/**
 * Optional scenarios of the browser preview, selected with the `preview` query parameter. They
 * are never used by the desktop app, which always shows backend data, and nothing is stored in
 * any of them.
 *
 * - `?preview=review` shows states the default preview cannot show, all SYNTHETIC: no collection
 *   warnings while sources still have issues, Hermes at the limit of 8 custom locations, and
 *   `Add location…` answering `added` after a short synthetic wait (so "Waiting for the dialog…"
 *   and the success message can be captured).
 * - `?preview=showcase` is a larger SYNTHETIC dataset for documentation screenshots (see
 *   `buildShowcasePreviewPayload`).
 */
export type SyntheticPreviewScenario = "default" | "review" | "showcase";

/** The scenario named by a location search string (`window.location.search`). */
export function syntheticPreviewScenario(search: string): SyntheticPreviewScenario {
  const value = new URLSearchParams(search).get("preview");
  return value === "review" || value === "showcase" ? value : "default";
}

/** How long the review scenario pretends the native dialog is open. */
export const SYNTHETIC_PREVIEW_DIALOG_MS = 1500;

/** The preview's answer to `Add location…` (no dialog, no invoke, nothing stored). */
export function syntheticPreviewAdd(scenario: SyntheticPreviewScenario): Promise<LocationChange> {
  if (scenario !== "review") return Promise.resolve(SYNTHETIC_PREVIEW_ADD_REJECTION);
  return new Promise((resolve) =>
    setTimeout(() => resolve({ status: "added" }), SYNTHETIC_PREVIEW_DIALOG_MS),
  );
}

/** Extra Hermes custom locations of the review scenario (8 in total: the limit). */
const REVIEW_HERMES_EXTRA = Array.from(
  { length: 7 },
  (_, i) => `/synthetic/hermes-profile-archive-${i + 2}`,
);

function syntheticCustomLocations(scenario: SyntheticPreviewScenario): CustomLocationsInfo {
  return {
    persistent: false,
    max_per_adapter: 8,
    adapters: Object.entries(CUSTOM_ROLES).map(([adapter_id, roles]) => ({
      adapter_id,
      roles,
      locations: [
        ...(CUSTOM_ENTRIES[adapter_id] ?? []),
        ...(scenario === "review" && adapter_id === "hermes"
          ? REVIEW_HERMES_EXTRA.map((path) => ({ path, role: "agent_root" as const }))
          : []),
      ].map(({ path, role }) => ({
        path,
        display: external(path),
        role,
      })),
    })),
    notice: SYNTHETIC_MEMORY_NOTICE,
  };
}

/**
 * The review scenario derived from the default payload: no warnings, hence no store that would
 * need an unknown-format warning, and the extra Hermes custom locations as existing search
 * locations. Source issues remain (rejected or missing custom locations).
 */
function reviewScenario(payload: ViewPayload): ViewPayload {
  return {
    ...payload,
    warnings: [],
    source_health: payload.source_health.map((h) => ({
      ...h,
      stores: h.stores.filter((s) => s.status.kind !== "unknown_format"),
      locations:
        h.adapter_id === "hermes"
          ? [
              ...h.locations,
              ...REVIEW_HERMES_EXTRA.map((path) =>
                loc(external(path), custom(), "agent_root", { kind: "exists" }),
              ),
            ]
          : h.locations,
    })),
    custom_locations: syntheticCustomLocations("review"),
  };
}

// --- Deterministic pseudo-random helpers (keyed on absolute slot index, no Math.random) ---------

function hash01(a: number, b: number): number {
  let h = (Math.imul(a | 0, 0x9e3779b1) ^ Math.imul(b | 0, 0x85ebca6b)) >>> 0;
  h = Math.imul(h ^ (h >>> 15), 0x2c1b3c6d) >>> 0;
  h = Math.imul(h ^ (h >>> 12), 0x297a2d39) >>> 0;
  h = (h ^ (h >>> 15)) >>> 0;
  return h / 4_294_967_296;
}

// Local-time working-day activity curve (index = local hour).
const HOUR_CURVE = [
  0.02, 0.01, 0.01, 0.01, 0.01, 0.03, 0.08, 0.2, 0.5, 0.85, 1, 0.95, 0.55, 0.7, 1, 0.95, 0.85,
  0.7, 0.4, 0.3, 0.35, 0.3, 0.15, 0.06,
];

/**
 * Spread `total` tokens across 5-minute usage buckets between `start` and `end` following a
 * weekday/hour activity pattern. The returned buckets sum EXACTLY to `total`.
 */
function spreadBuckets(
  total: number,
  start: number,
  end: number,
  seed: number,
  opts: { uniform?: boolean; boostTailSecs?: number } = {},
): UsageBucket[] {
  const first = Math.floor(start / BUCKET_SECONDS) * BUCKET_SECONDS;
  const last = Math.floor(end / BUCKET_SECONDS) * BUCKET_SECONDS;
  const slots: { ts: number; w: number }[] = [];
  for (let ts = first; ts <= last; ts += BUCKET_SECONDS) {
    let w = 1;
    if (!opts.uniform) {
      const d = new Date(ts * 1000);
      const weekend = d.getDay() === 0 || d.getDay() === 6;
      const base = HOUR_CURVE[d.getHours()] * (weekend ? 0.22 : 1);
      const block = hash01(seed, Math.floor(ts / 1_800));
      const activeBlock = block < Math.min(0.95, base * 1.15 + 0.04);
      w = activeBlock ? base * (0.4 + 1.2 * hash01(seed + 7, Math.floor(ts / BUCKET_SECONDS))) : 0;
    }
    if (opts.boostTailSecs && end - ts <= opts.boostTailSecs) {
      w = Math.max(w, 0.35) * 4;
    }
    slots.push({ ts, w });
  }
  if (!slots.some((s) => s.w > 0)) slots[slots.length - 1].w = 1;
  const sumW = slots.reduce((a, s) => a + s.w, 0);
  const out: UsageBucket[] = [];
  let allocated = 0;
  let lastIdx = -1;
  for (const s of slots) {
    if (s.w <= 0) continue;
    const v = Math.floor((total * s.w) / sumW);
    allocated += v;
    out.push([s.ts, v]);
    lastIdx = out.length - 1;
  }
  out[lastIdx][1] += total - allocated;
  return out.filter((b) => b[1] > 0);
}

// --- Session construction ----------------------------------------------------------------------

function mkSession(p: Partial<Session> & Pick<Session, "id" | "source" | "path">): Session {
  return {
    parent_id: null,
    profile: "default",
    model: null,
    title: null,
    updated_at: null,
    status: "unknown",
    input_tokens: null,
    output_tokens: null,
    cache_read_tokens: null,
    cache_write_tokens: null,
    context_tokens: null,
    context_limit: null,
    cost_usd: null,
    cost_kind: null,
    evidence: "",
    model_usage: null,
    mixed_model: false,
    relation: null,
    root_id: null,
    started_at: null,
    ended_at: null,
    live: null,
    agent_type: null,
    agent_name: null,
    task_label: null,
    channel: null,
    cwd: null,
    git_branch: null,
    project: null,
    message_count: null,
    tool_call_count: null,
    api_call_count: null,
    reasoning_tokens: null,
    api_seconds: null,
    tool_seconds: null,
    lines_added: null,
    lines_removed: null,
    files_touched: null,
    error_count: null,
    cancel_count: null,
    compaction_count: null,
    reasoning_effort: null,
    permission_mode: null,
    client_version: null,
    cost_scope: null,
    total_tokens_reported: null,
    usage_buckets: null,
    links: null,
    rate_limit: null,
    ...p,
  };
}

function usageOf(model: string, s: Partial<Session>, calls: number | null): ModelUsage[] {
  return [
    {
      model,
      input_tokens: s.input_tokens ?? null,
      output_tokens: s.output_tokens ?? null,
      cache_read_tokens: s.cache_read_tokens ?? null,
      cache_write_tokens: s.cache_write_tokens ?? null,
      reasoning_tokens: null,
      api_call_count: calls,
      cost_usd: null,
      cost_kind: null,
    },
  ];
}

const isRunning = (s: Session): boolean => s.status === "active" || s.live === true;

// --- Derived aggregates (mirror convoylens-core usage/filters/tree semantics) -------------------
// Every multi-session sum counts a wrapper row once (wrapper-covered-once rule, `countedRows`).

export function breakdownOf(rows: Session[]): TokenBreakdown {
  const out: TokenBreakdown = {
    fresh_input: 0,
    unclassified_input: 0,
    cache_read: 0,
    cache_write: 0,
    output: 0,
    total: 0,
    cache_share: null,
    cache_fraction: null,
    measurable: 0,
    cache_measurable: 0,
    count: 0,
  };
  let cacheScopedTotal = 0;
  let cacheScopedOutput = 0;
  for (const r of countedRows(rows)) {
    out.count += 1;
    const total = ownTotal(r);
    if (total === null) continue;
    out.measurable += 1;
    out.total += total;
    out.output += r.output_tokens ?? 0;
    if (
      r.input_tokens !== null &&
      r.cache_read_tokens !== null &&
      r.cache_write_tokens !== null
    ) {
      out.cache_measurable += 1;
      out.fresh_input += r.input_tokens - r.cache_read_tokens - r.cache_write_tokens;
      out.cache_read += r.cache_read_tokens;
      out.cache_write += r.cache_write_tokens;
      cacheScopedTotal += total;
      cacheScopedOutput += r.output_tokens ?? 0;
    } else {
      out.unclassified_input += r.input_tokens ?? 0;
    }
  }
  if (out.cache_measurable > 0 && cacheScopedTotal > 0) {
    out.cache_share = out.cache_read / cacheScopedTotal;
  }
  if (out.cache_measurable > 0) {
    const denom = out.fresh_input + out.cache_read + out.cache_write + cacheScopedOutput;
    if (denom > 0) out.cache_fraction = (out.cache_read + out.cache_write) / denom;
  }
  return out;
}

export function costOf(rows: Session[]): {
  total_usd: number | null;
  rows_with_cost: number;
  total_rows: number;
} {
  const byId = new Map(rows.map((r) => [r.id, r]));
  const counted = countedRows(rows);
  let total = 0;
  let count = 0;
  for (const r of counted) {
    if (r.cost_usd === null || !Number.isFinite(r.cost_usd)) continue;
    let covered = false;
    let cur = r.parent_id ? byId.get(r.parent_id) : undefined;
    while (cur) {
      if (cur.cost_scope === "tree" && cur.cost_usd !== null) {
        covered = true;
        break;
      }
      cur = cur.parent_id ? byId.get(cur.parent_id) : undefined;
    }
    if (covered) continue;
    total += r.cost_usd;
    count += 1;
  }
  return {
    total_usd: count > 0 ? Math.round(total * 1e6) / 1e6 : null,
    rows_with_cost: count,
    total_rows: counted.length,
  };
}

function ymd(d: Date): string {
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${d.getFullYear()}-${m}-${day}`;
}

function ownStats(row: Session): NodeStats {
  const tokens = ownTotal(row);
  return {
    sessions: 1,
    active: row.status === "active" ? 1 : 0,
    live: row.live === true ? 1 : 0,
    recent: row.status === "recent" ? 1 : 0,
    subagents: 0,
    subagents_running: 0,
    own_tokens: tokens,
    subtree_tokens: tokens,
    measurable: tokens === null ? 0 : 1,
    latest: row.updated_at,
    earliest: row.started_at ?? row.updated_at,
  };
}

/** Counted (non-context) session rows of `nodes` and all their descendants. */
function subtreeRows(nodes: TreeNode[]): Session[] {
  const out: Session[] = [];
  const stack = [...nodes];
  while (stack.length) {
    const n = stack.pop()!;
    if (n.kind === "session" && n.row && !n.context) out.push(n.row);
    for (const c of n.children) stack.push(c);
  }
  return out;
}

function combineStats(
  base: NodeStats,
  children: TreeNode[],
  isGroup: boolean,
  selfRow: Session | null,
): NodeStats {
  const s = { ...base };
  for (const c of children) {
    const sub = c.stats;
    s.sessions += sub.sessions;
    s.active += sub.active;
    s.live += sub.live;
    s.recent += sub.recent;
    s.subagents += sub.subagents;
    s.subagents_running += sub.subagents_running;
    if (c.kind === "session" && c.row?.relation === "subagent") {
      s.subagents += 1;
      if (isRunning(c.row)) s.subagents_running += 1;
    }
    if (sub.latest !== null) s.latest = s.latest === null ? sub.latest : Math.max(s.latest, sub.latest);
    if (sub.earliest !== null) {
      s.earliest = s.earliest === null ? sub.earliest : Math.min(s.earliest, sub.earliest);
    }
  }
  // Subtree sum over the subtree's sessions as one set: covered wrappers counted once
  // (mirrors `tree::compute_stats`).
  const measured = countedRows([...(selfRow ? [selfRow] : []), ...subtreeRows(children)])
    .map(ownTotal)
    .filter((t): t is number => t !== null);
  s.measurable = measured.length;
  s.subtree_tokens = measured.length > 0 ? measured.reduce((a, b) => a + b, 0) : null;
  if (isGroup) s.own_tokens = s.subtree_tokens;
  return s;
}

export function sessionNode(row: Session, children: TreeNode[] = []): TreeNode {
  return {
    iid: row.id,
    kind: "session",
    key: row.id,
    row,
    children,
    stats: combineStats(ownStats(row), children, false, row),
    context: false,
    orphan: false,
    segment: null,
    title: null,
  };
}

export function groupNode(key: string, children: TreeNode[]): TreeNode {
  const zero: NodeStats = {
    sessions: 0,
    active: 0,
    live: 0,
    recent: 0,
    subagents: 0,
    subagents_running: 0,
    own_tokens: null,
    subtree_tokens: null,
    measurable: 0,
    latest: null,
    earliest: null,
  };
  return {
    iid: `group:${key}`,
    kind: "group",
    key,
    row: null,
    children,
    stats: combineStats(zero, children, true, null),
    context: false,
    orphan: false,
    segment: null,
    title: null,
  };
}

export interface UsageSeries {
  hourly: number[];
  dayKeys: string[];
  dailyMap: Map<string, Record<string, number>>;
  dailyAttributed: Set<string>;
  heatGrid: number[][];
  heatAttributed: Set<string>;
  heatTotal: number;
  heatActive: number;
}

/**
 * 24h hourly bars, 14-day daily series by source and 28-day heatmap (mirror of
 * `usage::hourly_tokens` / `daily_series` / `heatmap`). Covered wrappers are skipped, so each
 * measurement lands in the series once (by the wrapped session's source).
 */
export function usageSeriesOf(rows: Session[], now: number): UsageSeries {
  const counted = countedRows(rows);
  const hourly = new Array<number>(24).fill(0);
  for (const r of counted) {
    for (const [ts, tok] of r.usage_buckets ?? []) {
      if (ts > now) continue;
      const age = Math.floor((now - ts) / HOUR);
      if (age >= 0 && age < 24) hourly[23 - age] += tok;
    }
  }

  const today = new Date(now * 1000);
  const dayKeys = Array.from({ length: 14 }, (_, i) =>
    ymd(new Date(today.getFullYear(), today.getMonth(), today.getDate() - (13 - i))),
  );
  const dailyMap = new Map<string, Record<string, number>>(dayKeys.map((k) => [k, {}]));
  const dailyAttributed = new Set<string>();
  const heatGrid = Array.from({ length: 7 }, () => new Array<number>(24).fill(0));
  const heatCutoff = now - 28 * DAY;
  const heatAttributed = new Set<string>();
  const addHeat = (ts: number, tok: number) => {
    const d = new Date(ts * 1000);
    heatGrid[(d.getDay() + 6) % 7][d.getHours()] += tok;
  };
  for (const r of counted) {
    if (r.usage_buckets) {
      for (const [ts, tok] of r.usage_buckets) {
        const entry = dailyMap.get(ymd(new Date(ts * 1000)));
        if (entry) entry[r.source] = (entry[r.source] ?? 0) + tok;
        if (ts >= heatCutoff && ts <= now + BUCKET_SECONDS) addHeat(ts, tok);
      }
      continue;
    }
    // Honest fallback for sources without 5-minute buckets: attribute by session timestamps.
    const total = ownTotal(r);
    if (total === null || total <= 0 || r.updated_at === null) continue;
    const entry = dailyMap.get(ymd(new Date(r.updated_at * 1000)));
    if (entry) {
      entry[r.source] = (entry[r.source] ?? 0) + total;
      dailyAttributed.add(r.source);
    }
    if (r.updated_at >= heatCutoff && r.updated_at <= now + BUCKET_SECONDS) {
      const start =
        r.started_at !== null && r.started_at <= r.updated_at && r.updated_at - r.started_at <= 12 * HOUR
          ? r.started_at
          : r.updated_at;
      const hourFloor = (ts: number) => {
        const d = new Date(ts * 1000);
        return ts - (d.getMinutes() * 60 + d.getSeconds());
      };
      const startHr = hourFloor(Math.max(start, heatCutoff));
      const endHr = hourFloor(r.updated_at);
      const span = Math.min(13, Math.max(1, Math.round((endHr - startHr) / HOUR) + 1));
      const per = Math.floor(total / span);
      const rem = total % span;
      for (let i = 0; i < span; i++) {
        addHeat(startHr + i * HOUR, per + (i === span - 1 ? rem : 0));
      }
      heatAttributed.add(r.source);
    }
  }
  const heatTotal = heatGrid.flat().reduce((a, b) => a + b, 0);
  const heatActive = heatGrid.flat().filter((v) => v > 0).length;
  return { hourly, dayKeys, dailyMap, dailyAttributed, heatGrid, heatAttributed, heatTotal, heatActive };
}

/** Sum of the per-row comparison estimates over `members`, covered wrappers skipped. */
export function estimateTotalOf(
  members: Session[],
  estimates: Record<string, number>,
): number | null {
  const vals = countedRows(members)
    .map((m) => estimates[m.id])
    .filter((v) => v !== undefined);
  return vals.length > 0 ? Math.round(vals.reduce((a, b) => a + b, 0) * 1e6) / 1e6 : null;
}

function countFacet(values: (string | null | undefined)[]): FacetEntry[] {
  const m = new Map<string, number>();
  for (const v of values) {
    if (v) m.set(v, (m.get(v) ?? 0) + 1);
  }
  return [...m.entries()]
    .map(([name, count]) => ({ name, count }))
    .sort((a, b) => b.count - a.count || a.name.localeCompare(b.name));
}

/** The synthetic preview payload; `scenario` selects an optional scenario. */
export function buildSyntheticPreviewPayload(
  scenario: SyntheticPreviewScenario = "default",
): ViewPayload {
  if (scenario === "showcase") return buildShowcasePreviewPayload();
  const payload = buildDefaultPreviewPayload();
  return scenario === "review" ? reviewScenario(payload) : payload;
}

function buildDefaultPreviewPayload(): ViewPayload {
  const now = Math.floor(Date.now() / 1000);

  // 1) Claude Code — running root session (cache-heavy, long-lived, nested subagent below).
  const claudeMain = mkSession({
    id: "claude-code:default:syn-cl-1",
    source: "Claude Code",
    model: "claude-opus-4-7",
    title: "Synthetic: ConvoyLens Core Engine",
    updated_at: now - 45,
    status: "active",
    input_tokens: 3_420_000,
    output_tokens: 61_000,
    cache_read_tokens: 3_010_000,
    cache_write_tokens: 260_000,
    context_tokens: 64_200,
    context_limit: 200_000,
    cost_usd: 14.92,
    cost_kind: "client_estimate",
    cost_scope: "tree",
    evidence: "Claude process PID 4242 (busy)",
    path: "/synthetic/.claude/projects/convoylens/syn-cl-1.jsonl",
    started_at: now - 5 * DAY - 2 * HOUR,
    live: true,
    channel: "cli",
    cwd: "/synthetic/convoylens",
    git_branch: "main",
    project: "convoylens",
    message_count: 540,
    tool_call_count: 1_460,
    api_call_count: 412,
    api_seconds: 3_480.2,
    tool_seconds: 1_126.8,
    lines_added: 8_420,
    lines_removed: 1_160,
    files_touched: 96,
    error_count: 7,
    cancel_count: 2,
    compaction_count: 3,
    permission_mode: "acceptEdits",
    client_version: "2.1.0",
  });
  claudeMain.model_usage = usageOf("claude-opus-4-7", claudeMain, 412);
  claudeMain.usage_buckets = spreadBuckets(
    ownTotal(claudeMain)!,
    claudeMain.started_at!,
    claudeMain.updated_at!,
    11,
    { boostTailSecs: 1_200 },
  );

  // 2) Claude Code — running subagent child (nested under the root; never part of root totals).
  const claudeChild = mkSession({
    id: "claude-code:default:syn-cl-1:agent-a7",
    parent_id: claudeMain.id,
    root_id: claudeMain.id,
    relation: "subagent",
    source: "Claude Code",
    model: "claude-haiku-4-5",
    title: "Synthetic: Subagent · Allowlist Drift Scan",
    updated_at: now - 20,
    status: "active",
    input_tokens: 58_000,
    output_tokens: 3_400,
    cache_read_tokens: 46_000,
    cache_write_tokens: 4_000,
    context_tokens: 38_000,
    context_limit: 200_000,
    evidence: "Claude subagent transcript updated 20s ago",
    path: "/synthetic/.claude/projects/convoylens/syn-cl-1/subagents/agent-a7.jsonl",
    started_at: now - 14 * 60,
    live: true,
    agent_type: "Explore",
    task_label: "Scan adapters for allowlist drift",
    channel: "cli",
    cwd: "/synthetic/convoylens",
    git_branch: "main",
    project: "convoylens",
    message_count: 22,
    tool_call_count: 41,
    api_call_count: 9,
    api_seconds: 48.6,
    tool_seconds: 21.3,
    lines_added: 0,
    lines_removed: 0,
    files_touched: 31,
    error_count: 0,
    cancel_count: 0,
    compaction_count: 0,
    permission_mode: "acceptEdits",
    client_version: "2.1.0",
  });
  claudeChild.model_usage = usageOf("claude-haiku-4-5", claudeChild, 9);
  claudeChild.usage_buckets = spreadBuckets(
    ownTotal(claudeChild)!,
    claudeChild.started_at!,
    claudeChild.updated_at!,
    13,
    { uniform: true },
  );

  // 3) Hermes — running cron session with provider rate-limit metadata (no 5-min buckets).
  const hermes = mkSession({
    id: "hermes:default:syn-hm-1",
    source: "Hermes",
    model: "claude-sonnet-4-6",
    title: "Synthetic: Hermes Nightly Docs Sweep",
    updated_at: now - 150,
    status: "active",
    input_tokens: 118_000,
    output_tokens: 6_200,
    cache_read_tokens: 92_000,
    cache_write_tokens: 12_000,
    context_tokens: 52_000,
    context_limit: 200_000,
    evidence: "Hermes gateway session open, last turn 150s ago",
    path: "/synthetic/.hermes/state.db#syn-hm-1",
    started_at: now - 2 * DAY,
    live: true,
    channel: "cron",
    cwd: "/synthetic/demo-api",
    git_branch: "main",
    project: "demo-api",
    message_count: 52,
    tool_call_count: 96,
    api_call_count: 38,
    api_seconds: 214.4,
    tool_seconds: 88.1,
    lines_added: 1_240,
    lines_removed: 310,
    files_touched: 22,
    error_count: 1,
    cancel_count: 0,
    compaction_count: 1,
    rate_limit: { used_percent: 61, window_minutes: 300, resets_at: now + 5_400, plan: "pro" },
  });
  hermes.model_usage = usageOf("claude-sonnet-4-6", hermes, 38);

  // 4) Codex — recent session with rate-limit metadata.
  const codexRev = mkSession({
    id: "codex:default:syn-cx-1",
    source: "Codex",
    model: "gpt-5",
    title: "Synthetic: Codex Parser Audit",
    updated_at: now - 1_200,
    status: "recent",
    input_tokens: 2_150_000,
    output_tokens: 96_000,
    cache_read_tokens: 1_760_000,
    cache_write_tokens: 0,
    context_tokens: 31_000,
    context_limit: 200_000,
    evidence: "recent heuristic from recorded update time (<=1h; not live proof)",
    path: "/synthetic/.codex/sessions/rollout-syn-cx-1.jsonl",
    started_at: now - 12 * DAY,
    channel: "cli",
    cwd: "/synthetic/convoylens",
    git_branch: "main",
    project: "convoylens",
    message_count: 330,
    tool_call_count: 880,
    api_call_count: 247,
    api_seconds: 2_105.9,
    tool_seconds: 744.2,
    lines_added: 3_050,
    lines_removed: 940,
    files_touched: 58,
    error_count: 4,
    cancel_count: 1,
    compaction_count: 2,
    reasoning_effort: "medium",
    client_version: "0.46.0",
    rate_limit: { used_percent: 38, window_minutes: 300, resets_at: now + 7_200, plan: "pro" },
  });
  codexRev.model_usage = usageOf("gpt-5", codexRev, 247);
  codexRev.usage_buckets = spreadBuckets(
    ownTotal(codexRev)!,
    codexRev.started_at!,
    codexRev.updated_at!,
    17,
  );

  // 5) OpenCode — idle session finished a few hours ago.
  const openCode = mkSession({
    id: "opencode:default:syn-oc-1",
    source: "OpenCode",
    model: "deepseek-v3.2",
    title: "Synthetic: OpenCode API Route Refactor",
    updated_at: now - 5 * HOUR,
    status: "idle",
    input_tokens: 640_000,
    output_tokens: 38_000,
    cache_read_tokens: 480_000,
    cache_write_tokens: 0,
    context_tokens: 71_000,
    context_limit: 128_000,
    cost_usd: 0.07,
    cost_kind: "reported",
    cost_scope: "own",
    evidence: "no activity for 5h (idle by recorded update time)",
    path: "/synthetic/.local/share/opencode/storage/session/syn-oc-1.json",
    started_at: now - 6 * DAY,
    channel: "cli",
    cwd: "/synthetic/demo-api",
    git_branch: "main",
    project: "demo-api",
    message_count: 120,
    tool_call_count: 301,
    api_call_count: 98,
    api_seconds: 612.0,
    tool_seconds: 233.5,
    lines_added: 1_880,
    lines_removed: 720,
    files_touched: 37,
    error_count: 2,
    cancel_count: 0,
    compaction_count: 0,
  });
  openCode.model_usage = usageOf("deepseek-v3.2", openCode, 98);
  openCode.usage_buckets = spreadBuckets(
    ownTotal(openCode)!,
    openCode.started_at!,
    openCode.updated_at!,
    23,
  );

  // 6) Gemini CLI — ended session from earlier in the period.
  const gemini = mkSession({
    id: "gemini-cli:default:syn-gm-1",
    source: "Gemini CLI",
    model: "gemini-2.5-pro",
    title: "Synthetic: Gemini CLI Docs Review",
    updated_at: now - 14 * HOUR,
    status: "ended",
    input_tokens: 410_000,
    output_tokens: 29_000,
    cache_read_tokens: 160_000,
    cache_write_tokens: 0,
    context_tokens: 94_000,
    context_limit: 1_000_000,
    evidence: "session file closed; last update 14h ago",
    path: "/synthetic/.gemini/tmp/syn-hash/chats/session-syn-gm-1.json",
    started_at: now - 17 * DAY,
    ended_at: now - 14 * HOUR,
    channel: "cli",
    cwd: "/synthetic/demo-api",
    git_branch: "main",
    project: "demo-api",
    message_count: 88,
    tool_call_count: 154,
    api_call_count: 63,
    api_seconds: 388.7,
    tool_seconds: 97.4,
    lines_added: 640,
    lines_removed: 205,
    files_touched: 14,
    error_count: 0,
    cancel_count: 0,
    compaction_count: 0,
  });
  gemini.model_usage = usageOf("gemini-2.5-pro", gemini, 63);
  gemini.usage_buckets = spreadBuckets(
    ownTotal(gemini)!,
    gemini.started_at!,
    gemini.updated_at!,
    29,
  );

  const rows: Session[] = [claudeMain, claudeChild, hermes, codexRev, openCode, gemini];

  // Synthetic OpenRouter-style comparison estimates (one per row, all priced models).
  const estimates: Record<string, number> = {
    [claudeMain.id]: 15.88,
    [claudeChild.id]: 0.03,
    [hermes.id]: 0.21,
    [codexRev.id]: 1.67,
    [openCode.id]: 0.07,
    [gemini.id]: 0.65,
  };

  // --- Tree ------------------------------------------------------------------------------------
  const claudeNode = sessionNode(claudeMain, [sessionNode(claudeChild)]);
  const hermesNode = sessionNode(hermes);
  const codexNode = sessionNode(codexRev);
  const openCodeNode = sessionNode(openCode);
  const geminiNode = sessionNode(gemini);
  const tree: TreeNode[] = [
    groupNode("__running__", [claudeNode, hermesNode]),
    groupNode("Codex", [codexNode]),
    groupNode("OpenCode", [openCodeNode]),
    groupNode("Gemini CLI", [geminiNode]),
  ];

  return assemblePreviewPayload({
    now,
    rows,
    estimates,
    tree,
    projectNames: ["convoylens", "demo-api"],
    sourceHealth: (healthFor, notFound) => [
        healthFor(
          "Hermes",
          6.4,
          "~/.hermes (synthetic)",
          [
            loc(home(".hermes"), DEFAULT_ORIGIN, "agent_root", { kind: "exists" }),
            loc(home(".hermes/profiles"), DEFAULT_ORIGIN, "data_root", { kind: "missing" }),
            loc(external("/synthetic/hermes-data"), env("HERMES_HOME"), "agent_root", {
              kind: "exists",
            }),
            loc(external(CUSTOM_HERMES), custom(), "agent_root", { kind: "missing" }),
          ],
          [
            store(home(".hermes/state.db"), DEFAULT_ORIGIN, {
              kind: "recognized",
              format: "SQLite sessions (synthetic)",
            }),
            store(
              external("/synthetic/hermes-data/state.db"),
              env("HERMES_HOME"),
              {
                kind: "recognized_empty",
                format: "SQLite sessions (synthetic)",
              },
              "stale pre-migration copy (synthetic)",
            ),
          ],
        ),
        healthFor(
          "Codex",
          4.8,
          "~/.codex (synthetic)",
          [
            loc(home(".codex"), DEFAULT_ORIGIN, "agent_root", { kind: "exists" }),
            loc(external("/synthetic/codex-home"), env("CODEX_HOME"), "agent_root", {
              kind: "exists",
            }),
          ],
          [
            store(external("/synthetic/codex-home/sessions"), env("CODEX_HOME"), {
              kind: "recognized",
              format: "JSONL rollouts (synthetic)",
            }),
            store(home(".codex/state_99.sqlite"), DEFAULT_ORIGIN, {
              kind: "unknown_format",
              expected: "state_5.sqlite (synthetic)",
            }),
          ],
        ),
        healthFor(
          "Claude Code",
          12.1,
          "~/.claude (synthetic)",
          [
            loc(home(".claude"), DEFAULT_ORIGIN, "agent_root", { kind: "exists" }),
            loc(home(".claude/projects"), DEFAULT_ORIGIN, "data_root", { kind: "exists" }),
          ],
          [
            store(home(".claude/projects"), DEFAULT_ORIGIN, {
              kind: "recognized",
              format: "JSONL transcripts (synthetic)",
            }),
          ],
        ),
        healthFor(
          "OpenCode",
          3.2,
          "~/.local/share/opencode (synthetic)",
          [
            loc(home(".local/share/opencode"), PLATFORM_ORIGIN, "data_root", { kind: "exists" }),
            loc(external(CUSTOM_OPENCODE_DATA), custom(), "data_root", { kind: "exists" }),
            loc(external(CUSTOM_OPENCODE_DB), custom(), "sqlite_file", {
              kind: "rejected",
              reason: "not a SQLite database (synthetic)",
            }),
          ],
          [
            store(home(".local/share/opencode/opencode.db"), PLATFORM_ORIGIN, {
              kind: "unreadable",
              detail: "database is locked (synthetic)",
            }),
            store(home(".local/share/opencode/storage"), PLATFORM_ORIGIN, {
              kind: "rejected",
              reason: "symlink below the location root (synthetic)",
            }),
          ],
        ),
        healthFor(
          "Gemini CLI",
          2.6,
          "~/.gemini (synthetic)",
          [
            loc(home(".gemini"), DEFAULT_ORIGIN, "agent_root", { kind: "exists" }),
            loc(external(CUSTOM_GEMINI), custom(), "data_root", { kind: "exists" }),
          ],
          [
            store(
              external(
                "/synthetic/volumes/shared-workstation-archive/team-agent-data/projects/long-running-experiments/gemini-cli/sessions-2026",
              ),
              env("GEMINI_CLI_HOME"),
              { kind: "recognized", format: "JSONL checkpoints (synthetic)" },
            ),
          ],
        ),
        notFound("Cursor", 0.4, [
          loc(home(".config/Cursor/User"), PLATFORM_ORIGIN, "editor_user_root", {
            kind: "missing",
          }),
          loc(home(".cursor"), DEFAULT_ORIGIN, "agent_root", { kind: "missing" }),
        ]),
        notFound("Cline", 0.3, [
          loc(home(".cline"), DEFAULT_ORIGIN, "agent_root", { kind: "missing" }),
          loc(external(CUSTOM_CLINE), custom(), "data_root", { kind: "missing" }),
        ]),
        notFound("Aider", 0.2, [
          loc(home(".aider/analytics.jsonl"), DEFAULT_ORIGIN, "analytics_file", {
            kind: "missing",
          }),
        ]),
        notFound("Copilot CLI", 0.2),
    ],
    // Consistent with the stores above: one unknown-format warning per such store and one
    // load-time custom-location refusal (names only, never the path).
    warnings: [
      "Settings: custom location for Cursor ignored: network paths are not scanned; remove it from settings.json",
      "Codex: store found at ~/.codex/state_99.sqlite but its format is not recognized (state_5.sqlite (synthetic)). Sessions from it are not shown; ConvoyLens may need an update.",
    ],
    environmentNotes: [SYNTHETIC_MEMORY_NOTICE],
    customLocations: syntheticCustomLocations("default"),
  });
}

// --- Shared derivation (every scenario) ---------------------------------------------------------

type HealthFor = (
  source: string,
  durationMs: number,
  detail: string,
  locations?: LocationReport[],
  stores?: StoreReport[],
) => SourceHealth;
type NotFound = (source: string, durationMs: number, locations?: LocationReport[]) => SourceHealth;

/** What a scenario provides; everything else is derived from `rows`. */
interface PreviewParts {
  now: number;
  rows: Session[];
  /** Synthetic OpenRouter-style comparison estimates per session ID. */
  estimates: Record<string, number>;
  tree: TreeNode[];
  projectNames: string[];
  sourceHealth: (healthFor: HealthFor, notFound: NotFound) => SourceHealth[];
  warnings: string[];
  environmentNotes: string[];
  customLocations: CustomLocationsInfo;
}

/** Builds a preview payload whose aggregates are all derived from the scenario's rows. */
function assemblePreviewPayload(parts: PreviewParts): ViewPayload {
  const { now, rows, estimates, tree } = parts;
  const estimateTotal = (members: Session[]): number | null => estimateTotalOf(members, estimates);

  // --- Usage series ----------------------------------------------------------------------------
  const { hourly, dayKeys, dailyMap, dailyAttributed, heatGrid, heatAttributed, heatTotal, heatActive } =
    usageSeriesOf(rows, now);
  const withBuckets = rows.filter((r) => (r.usage_buckets ?? []).length > 0).length;

  // Burn rate: tokens/min over the last 10 minutes of 5-minute buckets (running/recent rows).
  const burn_rates: Record<string, number> = {};
  for (const r of rows) {
    if (!(isRunning(r) || r.status === "recent") || !r.usage_buckets) continue;
    const sum = r.usage_buckets
      .filter(([ts]) => ts >= now - 600 && ts <= now + BUCKET_SECONDS)
      .reduce((a, [, tok]) => a + tok, 0);
    if (sum > 0) burn_rates[r.id] = sum / 10;
  }

  // --- Facets, projects, source health ---------------------------------------------------------
  const inWindow = (r: Session, secs: number) =>
    isRunning(r) || (r.updated_at !== null && r.updated_at >= now - secs);
  const sourceFacet: Record<string, number> = { all: rows.length };
  for (const r of rows) sourceFacet[r.source] = (sourceFacet[r.source] ?? 0) + 1;

  // The name "" stands for the sessions without a project (the "unassigned" bucket of the core).
  const projectNames = parts.projectNames;
  const projects: ProjectSummary[] = projectNames
    .map((name) => {
      const members = rows.filter((r) => (r.project ?? "") === name);
      const sources = [...new Set(members.map((m) => m.source))];
      const models = countFacet(members.map((m) => m.model)).map((m) => m.name);
      const cost = costOf(members);
      const sum = (key: "lines_added" | "lines_removed") =>
        members.reduce<number | null>(
          (acc, m) => (m[key] === null ? acc : (acc ?? 0) + (m[key] as number)),
          null,
        );
      return {
        name,
        display_path: name === "" ? null : `/synthetic/${name}`,
        sessions: members.length,
        subagents: members.filter((m) => m.relation === "subagent").length,
        running: members.filter((m) => m.status === "active").length,
        open: members.filter((m) => m.live === true && m.status !== "active").length,
        sources,
        models,
        breakdown: breakdownOf(members),
        cost_usd: cost.total_usd,
        estimated_cost_usd: estimateTotal(members),
        lines_added: sum("lines_added"),
        lines_removed: sum("lines_removed"),
        latest: Math.max(...members.map((m) => m.updated_at ?? 0)),
        cross_project_wraps: crossProjectWraps(name, members, rows),
      };
    })
    .sort(
      (a, b) =>
        Number(b.running + b.open > 0) - Number(a.running + a.open > 0) ||
        (b.latest ?? 0) - (a.latest ?? 0) ||
        a.name.localeCompare(b.name),
    );

  const healthFor = (
    source: string,
    durationMs: number,
    detail: string,
    locations: LocationReport[] = [],
    stores: StoreReport[] = [],
  ): SourceHealth => {
    const members = rows.filter((r) => r.source === source);
    const ids = new Set(rows.map((r) => r.id));
    return {
      adapter_id: ADAPTER_IDS[source] ?? null,
      source,
      detected: true,
      accent_color: DEFAULT_SOURCE_COLORS[source] ?? null,
      sessions: members.length,
      with_tokens: members.filter((m) => ownTotal(m) !== null).length,
      with_title: members.filter((m) => m.title !== null).length,
      with_parent: members.filter((m) => m.parent_id !== null).length,
      parent_resolved: members.filter((m) => m.parent_id !== null && ids.has(m.parent_id)).length,
      with_context: members.filter((m) => m.context_tokens !== null).length,
      live: members.filter((m) => m.live === true).length,
      duration_ms: durationMs,
      detail,
      locations,
      stores,
    };
  };
  const notFound = (
    source: string,
    durationMs: number,
    locations: LocationReport[] = [],
  ): SourceHealth => ({
    adapter_id: ADAPTER_IDS[source] ?? null,
    source,
    detected: false,
    accent_color: DEFAULT_SOURCE_COLORS[source] ?? null,
    sessions: 0,
    with_tokens: 0,
    with_title: 0,
    with_parent: 0,
    parent_resolved: 0,
    with_context: 0,
    live: 0,
    duration_ms: durationMs,
    detail: null,
    locations,
    stores: [],
  });

  const filteredSubagents = rows.filter((r) => r.relation === "subagent").length;

  return {
    collected_at: now,
    total_duration_ms: 31.6,
    fingerprint: "0000000000000001",
    total_sessions: rows.length,
    running_count: rows.filter((r) => r.status === "active").length,
    open_count: rows.filter((r) => r.live === true && r.status !== "active").length,
    filtered_count: rows.length,
    filtered_subagents: filteredSubagents,
    outside_period_hits: 0,
    tree,
    projects,
    facets: {
      period: {
        live: rows.filter(isRunning).length,
        "1h": rows.filter((r) => inWindow(r, HOUR)).length,
        "24h": rows.filter((r) => inWindow(r, DAY)).length,
        "7d": rows.filter((r) => inWindow(r, 7 * DAY)).length,
        custom: rows.filter((r) => inWindow(r, 4 * HOUR)).length,
        all: rows.length,
      },
      source: sourceFacet,
      project: countFacet(rows.map((r) => r.project)),
      channel: countFacet(rows.map((r) => r.channel)),
      model: countFacet(
        rows.flatMap((r) => [...new Set([r.model, ...(r.model_usage ?? []).map((u) => u.model)])]),
      ),
    },
    breakdown: breakdownOf(rows),
    cost_summary: costOf(rows),
    estimated_cost_usd: estimateTotal(rows),
    estimated_cost_rows: countedRows(rows).filter((r) => estimates[r.id] !== undefined).length,
    hourly_tokens: hourly,
    bucket_coverage: [withBuckets, rows.length],
    daily_series: {
      days: dayKeys.map((date) => ({ date, by_source: dailyMap.get(date) ?? {} })),
      attributed_sources: [...dailyAttributed].sort(),
    },
    heatmap: {
      grid: heatGrid,
      attributed_sources: [...heatAttributed].sort(),
      active_cells: heatActive,
      total_tokens: heatTotal,
    },
    links: {},
    estimates,
    burn_rates,
    source_health: parts.sourceHealth(healthFor, notFound),
    source_colors: DEFAULT_SOURCE_COLORS,
    warnings: parts.warnings,
    environment_notes: parts.environmentNotes,
    pricing_status: { model_count: 320, age_days: 2.0, stale: false },
    doctor_text: "Synthetic preview diagnostics report",
    custom_locations: parts.customLocations,
  };
}

// --- Showcase scenario (documentation screenshots) ----------------------------------------------

const MINUTE = 60;

/** Evidence texts in the wording of the adapters (`conservative_status` and each adapter). */
const EV_RECENT = "recent heuristic from recorded update time (<=1h; not live proof)";
const EV_IDLE = "recorded session activity; no live-session evidence";
const EV_IDLE_COMPLETED = "latest recorded turn completed; no live-session evidence";

/**
 * SYNTHETIC price list in USD per million tokens (fresh input, cache read, cache write, output).
 * Every cost and every comparison estimate of the showcase is computed from it, so amounts are
 * linear in the token counts, as in the real price calculation.
 */
const SHOWCASE_RATES: Record<string, [number, number, number, number]> = {
  "claude-opus-4-7": [15, 1.5, 18.75, 75],
  "claude-sonnet-4-6": [3, 0.3, 3.75, 15],
  "claude-haiku-4-5": [1, 0.1, 1.25, 5],
  "gpt-5": [1.25, 0.125, 0, 10],
  "gpt-5-mini": [0.25, 0.025, 0, 2],
  "gemini-2.5-pro": [1.25, 0.31, 0, 10],
  "deepseek-v3.2": [0.27, 0.07, 0, 1.1],
  "grok-code-fast-1": [0.2, 0.02, 0, 1.5],
};

/**
 * Cost of a session's own tokens by the synthetic price list. `null` without a listed model or
 * without input, output and cache-read counts; an unknown cache-write count is priced as input.
 */
function showcaseCost(row: Session): number | null {
  const rates = row.model === null ? undefined : SHOWCASE_RATES[row.model];
  if (
    !rates ||
    row.input_tokens === null ||
    row.output_tokens === null ||
    row.cache_read_tokens === null
  ) {
    return null;
  }
  const cacheWrite = row.cache_write_tokens ?? 0;
  const fresh = row.input_tokens - row.cache_read_tokens - cacheWrite;
  const usd =
    (fresh * rates[0] +
      row.cache_read_tokens * rates[1] +
      cacheWrite * rates[2] +
      row.output_tokens * rates[3]) /
    1e6;
  return Math.round(usd * 1e4) / 1e4;
}

/** Synthetic store path of a showcase session, in the layout of its agent. */
function showcasePath(adapter: string, project: string | null, key: string): string {
  const id = `syn-sc-${key}`;
  switch (adapter) {
    case "claude-code":
      return `/synthetic/.claude/projects/${project}/${id}.jsonl`;
    case "codex":
      return `/synthetic/.codex/sessions/rollout-${id}.jsonl`;
    case "hermes":
      return `/synthetic/.hermes/state.db#${id}`;
    case "gemini-cli":
      return `/synthetic/.gemini/tmp/syn-hash/chats/session-${id}.jsonl`;
    case "cursor":
      return `/synthetic/.config/Cursor/User/globalStorage/state.vscdb#${id}`;
    case "opencode":
      return `/synthetic/.local/share/opencode/opencode.db#${id}`;
    case "cline":
      return `/synthetic/.cline/data/sessions/${id}/${id}.messages.json`;
    case "copilot-cli":
      return `/synthetic/.copilot/session-state/${id}/events.jsonl`;
    case "grok":
      return `/synthetic/.grok/sessions/${project}/${id}/updates.jsonl`;
    default:
      return `/synthetic/.gemini/antigravity/conversations/${id}.db`;
  }
}

/** Compact description of one showcase session (all values SYNTHETIC). */
interface ShowcaseSpec {
  /** Adapter ID, also the prefix of the synthetic session ID. */
  adapter: string;
  /** Unique suffix of the synthetic session ID (`<adapter>:default:syn-sc-<key>`). */
  key: string;
  source: string;
  model: string | null;
  /** `null` where the adapter reads no title (the tree then shows the session ID). */
  title: string | null;
  /** `null` where the agent records no working directory (Gemini CLI). */
  project: string | null;
  status: Session["status"];
  evidence: string;
  /** Seconds since the last update. */
  age: number;
  /** Seconds since the session started. */
  startedAgo: number;
  /**
   * Input (cache included), output, cache read, cache write. The cache write is `null` where the
   * agent does not record it; the whole entry is `null` where the agent exposes no token data.
   */
  tokens: [number, number, number, number | null] | null;
  /** Context tokens and context limit. */
  context?: [number, number];
  /** How the agent records its own cost; the amount comes from the synthetic price list. */
  cost?: { kind: string; scope: "own" | "tree" };
  /** Seed of the 5-minute usage buckets; omitted for sources without buckets. */
  bucketSeed?: number;
  uniformBuckets?: boolean;
  /** Further fields that this adapter fills (see the support matrix in the README). */
  extra?: Partial<Session>;
}

function showcaseSession(now: number, s: ShowcaseSpec): Session {
  const [input, output, cacheRead, cacheWrite] = s.tokens ?? [null, null, null, null];
  const row = mkSession({
    id: `${s.adapter}:default:syn-sc-${s.key}`,
    source: s.source,
    model: s.model,
    title: s.title,
    updated_at: now - s.age,
    started_at: now - s.startedAgo,
    status: s.status,
    evidence: s.evidence,
    input_tokens: input,
    output_tokens: output,
    cache_read_tokens: cacheRead,
    cache_write_tokens: cacheWrite,
    context_tokens: s.context?.[0] ?? null,
    context_limit: s.context?.[1] ?? null,
    path: showcasePath(s.adapter, s.project, s.key),
    channel: "cli",
    cwd: s.project === null ? null : `/synthetic/${s.project}`,
    project: s.project,
    ...s.extra,
  });
  const total = ownTotal(row);
  if (row.model !== null && total !== null) {
    row.model_usage = usageOf(row.model, row, row.api_call_count);
  }
  if (s.cost) {
    row.cost_usd = showcaseCost(row);
    row.cost_kind = s.cost.kind;
    row.cost_scope = s.cost.scope;
  }
  if (s.bucketSeed !== undefined && total !== null) {
    row.usage_buckets = spreadBuckets(
      total,
      row.started_at!,
      row.updated_at!,
      s.bucketSeed,
      s.uniformBuckets ? { uniform: true } : isRunning(row) ? { boostTailSecs: 1_200 } : {},
    );
  }
  return row;
}

/**
 * The showcase scenario (`?preview=showcase`): a larger SYNTHETIC dataset for documentation
 * screenshots. Ten agents, seven projects, running, open, recent, idle and ended sessions and two
 * nested subagents.
 *
 * Each session carries only what its adapter can report, so a screenshot shows no more than the
 * app does: no title for Gemini CLI, Cline and Copilot CLI (the tree shows the session ID), no
 * cache writes and no working directory for Gemini CLI, no token data for Cursor, a recorded cost
 * only for agents that store one. Statuses follow the adapters' rules and use their evidence
 * texts: "active" and "ended" need positive evidence (a busy registry entry, an open rollout
 * with a running turn, an unexpired turn lease; a finished subagent, an archived rollout, a
 * recorded end or shutdown), everything else is "recent" within an hour and "idle" after it.
 *
 * Titles carry no "Synthetic:" prefix and the banner is off; the status-bar badge, the `syn-` session IDs
 * and the `/synthetic/` paths mark the data. Every aggregate is derived by
 * `assemblePreviewPayload`, like the default preview.
 */
function buildShowcasePreviewPayload(): ViewPayload {
  const now = Math.floor(Date.now() / 1000);
  const session = (s: ShowcaseSpec): Session => showcaseSession(now, s);

  // --- Claude Code: a running session with two subagents, one recent and one idle session -------
  const claudeMain = session({
    adapter: "claude-code",
    key: "cl-1",
    source: "Claude Code",
    model: "claude-opus-4-7",
    title: "Refactor billing webhooks",
    project: "shop-api",
    status: "active",
    evidence: "Claude process PID 4242 (busy)",
    age: 30,
    startedAgo: 8 * DAY + 5 * HOUR,
    tokens: [2_640_000, 74_000, 2_310_000, 196_000],
    context: [128_400, 200_000],
    cost: { kind: "client_estimate", scope: "tree" },
    bucketSeed: 41,
    extra: {
      live: true,
      git_branch: "feat/webhook-retries",
      api_seconds: 1_486.2,
      tool_seconds: 612.8,
      lines_added: 1_840,
      lines_removed: 620,
      compaction_count: 2,
      permission_mode: "acceptEdits",
      client_version: "2.1.0",
    },
  });
  // A subagent gets no live flag of its own: recent by its update time until it has finished.
  const claudeExplore = session({
    adapter: "claude-code",
    key: "cl-1:agent-e3",
    source: "Claude Code",
    model: "claude-haiku-4-5",
    title: null,
    project: "shop-api",
    status: "recent",
    evidence: EV_RECENT,
    age: 15,
    startedAgo: 11 * MINUTE,
    tokens: [96_000, 5_200, 71_000, 9_000],
    context: [44_000, 200_000],
    bucketSeed: 43,
    uniformBuckets: true,
    extra: {
      parent_id: claudeMain.id,
      root_id: claudeMain.id,
      relation: "subagent",
      agent_type: "Explore",
      task_label: "Map webhook handlers and retry paths",
      path: "/synthetic/.claude/projects/shop-api/syn-sc-cl-1/subagents/agent-e3.jsonl",
      git_branch: "feat/webhook-retries",
      api_seconds: 61.7,
      tool_seconds: 24.9,
      permission_mode: "acceptEdits",
      client_version: "2.1.0",
    },
  });
  const claudePlan = session({
    adapter: "claude-code",
    key: "cl-1:agent-p1",
    source: "Claude Code",
    model: "claude-sonnet-4-6",
    title: null,
    project: "shop-api",
    status: "ended",
    evidence: "subagent finished (meta.json)",
    age: 38 * MINUTE,
    startedAgo: 52 * MINUTE,
    tokens: [142_000, 11_800, 101_000, 14_000],
    context: [61_000, 200_000],
    bucketSeed: 47,
    uniformBuckets: true,
    extra: {
      parent_id: claudeMain.id,
      root_id: claudeMain.id,
      relation: "subagent",
      agent_type: "Plan",
      task_label: "Plan the idempotency-key migration",
      path: "/synthetic/.claude/projects/shop-api/syn-sc-cl-1/subagents/agent-p1.jsonl",
      git_branch: "feat/webhook-retries",
      api_seconds: 74.3,
      tool_seconds: 9.6,
      permission_mode: "plan",
      client_version: "2.1.0",
    },
  });
  // The client estimate of a Claude Code root session covers its subagents (tree scope).
  claudeMain.cost_usd =
    Math.round(
      [claudeMain, claudeExplore, claudePlan].reduce((a, r) => a + (showcaseCost(r) ?? 0), 0) * 1e4,
    ) / 1e4;
  const claudeTokens = session({
    adapter: "claude-code",
    key: "cl-2",
    source: "Claude Code",
    model: "claude-sonnet-4-6",
    title: "Clean up design tokens",
    project: "shop-web",
    status: "recent",
    evidence: EV_RECENT,
    age: 22 * MINUTE,
    startedAgo: DAY + 2 * HOUR,
    tokens: [598_000, 31_000, 472_000, 41_000],
    context: [83_000, 200_000],
    cost: { kind: "client_estimate", scope: "tree" },
    bucketSeed: 61,
    extra: {
      git_branch: "chore/design-tokens",
      api_seconds: 548.6,
      tool_seconds: 203.1,
      lines_added: 1_120,
      lines_removed: 980,
      compaction_count: 1,
      permission_mode: "acceptEdits",
      client_version: "2.1.0",
    },
  });
  const claudeAdr = session({
    adapter: "claude-code",
    key: "cl-3",
    source: "Claude Code",
    model: "claude-sonnet-4-6",
    title: "Write ADR for queue retries",
    project: "shop-api",
    status: "idle",
    evidence: EV_IDLE_COMPLETED,
    age: 7 * HOUR,
    startedAgo: 3 * DAY,
    tokens: [286_000, 19_500, 214_000, 22_000],
    context: [47_000, 200_000],
    cost: { kind: "client_estimate", scope: "tree" },
    bucketSeed: 67,
    extra: {
      git_branch: "docs/adr-queue-retries",
      api_seconds: 312.4,
      tool_seconds: 41.9,
      lines_added: 310,
      lines_removed: 42,
      compaction_count: 0,
      permission_mode: "default",
      client_version: "2.1.0",
    },
  });

  // --- Codex: running (open rollout with a running turn), idle, and archived --------------------
  const codexLive = session({
    adapter: "codex",
    key: "cx-1",
    source: "Codex",
    model: "gpt-5",
    title: "Stabilize checkout e2e tests",
    project: "shop-web",
    status: "active",
    evidence: "rollout open by codex (PID 5120); turn running",
    age: 70,
    startedAgo: 6 * DAY + 3 * HOUR,
    tokens: [1_180_000, 52_000, 930_000, 0],
    context: [96_000, 272_000],
    bucketSeed: 53,
    extra: {
      live: true,
      git_branch: "fix/e2e-flakes",
      reasoning_effort: "high",
      client_version: "0.46.0",
      rate_limit: { used_percent: 72, window_minutes: 300, resets_at: now + 3_600, plan: "pro" },
    },
  });
  const codexRate = session({
    adapter: "codex",
    key: "cx-2",
    source: "Codex",
    model: "gpt-5",
    title: "Add rate limiter to public API",
    project: "shop-api",
    status: "idle",
    evidence: EV_IDLE_COMPLETED,
    age: 6 * HOUR + 30 * MINUTE,
    startedAgo: 11 * DAY,
    tokens: [1_940_000, 88_000, 1_610_000, 0],
    context: [142_000, 272_000],
    bucketSeed: 71,
    extra: {
      git_branch: "feat/rate-limiter",
      reasoning_effort: "medium",
      client_version: "0.46.0",
    },
  });
  const codexCi = session({
    adapter: "codex",
    key: "cx-3",
    source: "Codex",
    model: "gpt-5",
    title: "Move CI to reusable workflows",
    project: "infra-automation",
    status: "ended",
    evidence: "rollout archived by Codex (moved to archived_sessions)",
    age: 12 * HOUR,
    startedAgo: 8 * DAY,
    tokens: [760_000, 37_000, 598_000, 0],
    context: [68_000, 272_000],
    bucketSeed: 73,
    extra: {
      path: "/synthetic/.codex/archived_sessions/rollout-syn-sc-cx-3.jsonl",
      git_branch: "chore/reusable-workflows",
      reasoning_effort: "medium",
      client_version: "0.46.0",
    },
  });

  // --- Hermes: a cron run with an unexpired turn lease, and a run with a recorded end ------------
  const hermesCron = session({
    adapter: "hermes",
    key: "hm-1",
    source: "Hermes",
    model: "claude-sonnet-4-6",
    title: "Nightly dependency audit",
    project: "infra-automation",
    status: "active",
    evidence: "unexpired turn lease",
    age: 140,
    startedAgo: 34 * MINUTE,
    tokens: [164_000, 8_900, 121_000, 15_000],
    context: [58_000, 200_000],
    cost: { kind: "actual", scope: "own" },
    extra: {
      live: true,
      channel: "cron",
      git_branch: "main",
      message_count: 61,
      tool_call_count: 118,
      api_call_count: 46,
    },
  });
  const hermesReport = session({
    adapter: "hermes",
    key: "hm-2",
    source: "Hermes",
    model: "claude-opus-4-7",
    title: "Weekly usage report",
    project: "ops-reports",
    status: "ended",
    evidence: "recorded ended_at",
    age: 8 * HOUR,
    startedAgo: 8 * HOUR + 25 * MINUTE,
    tokens: [212_000, 14_200, 151_000, 19_000],
    context: [72_000, 200_000],
    cost: { kind: "actual", scope: "own" },
    extra: {
      channel: "cron",
      ended_at: now - 8 * HOUR,
      git_branch: "main",
      message_count: 44,
      tool_call_count: 79,
      api_call_count: 33,
    },
  });

  // --- Antigravity: open in the app (a live process holds the conversation), not running ---------
  const antigravityOpen = session({
    adapter: "antigravity",
    key: "ag-1",
    source: "Antigravity",
    model: "gemini-2.5-pro",
    title: "Prototype image pipeline",
    project: "media-pipeline",
    status: "recent",
    evidence: `${EV_RECENT}; Antigravity antigravity (PID 6120) open`,
    age: 6 * MINUTE,
    startedAgo: 5 * DAY,
    tokens: [702_000, 33_000, 418_000, 0],
    context: [212_000, 1_048_576],
    bucketSeed: 59,
    extra: {
      live: true,
      channel: "ide",
      message_count: 96,
      api_call_count: 71,
      error_count: 3,
    },
  });

  // --- No live evidence: recent within an hour, idle after it ------------------------------------
  const geminiChangelog = session({
    adapter: "gemini-cli",
    key: "gm-1",
    source: "Gemini CLI",
    model: "gemini-2.5-pro",
    title: null,
    project: null,
    status: "idle",
    evidence: EV_IDLE,
    age: 9 * HOUR,
    startedAgo: 2 * DAY,
    tokens: [318_000, 22_000, 126_000, null],
    context: [154_000, 1_048_576],
    bucketSeed: 79,
    extra: { message_count: 57, api_call_count: 41 },
  });
  const geminiLinks = session({
    adapter: "gemini-cli",
    key: "gm-2",
    source: "Gemini CLI",
    model: "gemini-2.5-pro",
    title: null,
    project: null,
    status: "idle",
    evidence: EV_IDLE,
    age: 15 * HOUR,
    startedAgo: 12 * DAY,
    tokens: [344_000, 21_000, 118_000, null],
    context: [94_000, 1_048_576],
    bucketSeed: 83,
    extra: { message_count: 73, api_call_count: 58 },
  });
  const cursorCopy = session({
    adapter: "cursor",
    key: "cu-1",
    source: "Cursor",
    model: null,
    title: "Onboarding flow copy pass",
    project: "shop-web",
    status: "idle",
    evidence: `${EV_IDLE}; Cursor local state DB has no token breakdown`,
    age: 9 * HOUR,
    startedAgo: DAY + 6 * HOUR,
    tokens: null,
    extra: {
      channel: "ide",
      lines_added: 214,
      lines_removed: 96,
      files_touched: 9,
    },
  });
  const openCode = session({
    adapter: "opencode",
    key: "oc-1",
    source: "OpenCode",
    model: "deepseek-v3.2",
    title: "Upgrade Terraform modules",
    project: "infra-automation",
    status: "recent",
    evidence: EV_RECENT,
    age: 40 * MINUTE,
    startedAgo: 4 * DAY,
    tokens: [512_000, 29_000, 356_000, 0],
    context: [71_000, 128_000],
    cost: { kind: "recorded", scope: "own" },
    bucketSeed: 89,
    extra: {
      message_count: 102,
      api_call_count: 84,
      lines_added: 1_430,
      lines_removed: 1_180,
      files_touched: 28,
      client_version: "2.0.4",
    },
  });
  const cline = session({
    adapter: "cline",
    key: "ce-1",
    source: "Cline",
    model: "claude-sonnet-4-6",
    title: null,
    project: "docs-site",
    status: "idle",
    evidence: EV_IDLE,
    age: 9 * HOUR,
    startedAgo: 3 * DAY + 4 * HOUR,
    tokens: [388_000, 24_000, 263_000, 38_000],
    context: [66_000, 200_000],
    cost: { kind: "recorded", scope: "own" },
    bucketSeed: 97,
    extra: { message_count: 79, api_call_count: 61, cancel_count: 0 },
  });
  const copilot = session({
    adapter: "copilot-cli",
    key: "cp-1",
    source: "Copilot CLI",
    model: "gpt-5-mini",
    title: null,
    project: "docs-site",
    status: "ended",
    evidence: "recorded session.shutdown event",
    age: 11 * HOUR,
    startedAgo: 7 * DAY,
    tokens: [221_000, 17_000, 148_000, 0],
    context: [38_000, 128_000],
    cost: { kind: "recorded", scope: "own" },
    bucketSeed: 101,
    extra: {
      ended_at: now - 11 * HOUR,
      git_branch: "main",
      api_call_count: 27,
      client_version: "1.0.12",
    },
  });
  // Grok Build has live detection, but this session is not in its registry: idle.
  const grok = session({
    adapter: "grok",
    key: "gk-1",
    source: "Grok",
    model: "grok-code-fast-1",
    title: "Profile bench harness",
    project: "perf-lab",
    status: "idle",
    evidence: EV_IDLE_COMPLETED,
    age: 13 * HOUR,
    startedAgo: 13 * DAY,
    tokens: [904_000, 41_000, 702_000, 0],
    context: [88_000, 256_000],
    bucketSeed: 103,
    extra: {
      channel: null,
      git_branch: "perf/bench-harness",
      message_count: 168,
      lines_added: 640,
      lines_removed: 510,
      files_touched: 17,
      error_count: 1,
      cancel_count: 0,
      compaction_count: 1,
    },
  });

  const rows: Session[] = [
    claudeMain,
    claudeExplore,
    claudePlan,
    codexLive,
    hermesCron,
    antigravityOpen,
    claudeTokens,
    claudeAdr,
    codexRate,
    codexCi,
    hermesReport,
    geminiChangelog,
    geminiLinks,
    cursorCopy,
    openCode,
    cline,
    copilot,
    grok,
  ];

  // OpenRouter-style comparison estimates: every session with a listed model and known input,
  // output and cache-read tokens, by the same synthetic price list.
  const estimates: Record<string, number> = {};
  for (const r of rows) {
    const usd = showcaseCost(r);
    if (usd !== null) estimates[r.id] = usd;
  }

  const tree: TreeNode[] = [
    groupNode("__running__", [
      sessionNode(claudeMain, [sessionNode(claudeExplore), sessionNode(claudePlan)]),
      sessionNode(codexLive),
      sessionNode(hermesCron),
      sessionNode(antigravityOpen),
    ]),
    // Source groups in the core's fixed order (`SOURCE_ORDER`), sessions by last update.
    groupNode("Hermes", [sessionNode(hermesReport)]),
    groupNode("Codex", [sessionNode(codexRate), sessionNode(codexCi)]),
    groupNode("Claude Code", [sessionNode(claudeTokens), sessionNode(claudeAdr)]),
    groupNode("Grok", [sessionNode(grok)]),
    groupNode("OpenCode", [sessionNode(openCode)]),
    groupNode("Gemini CLI", [sessionNode(geminiChangelog), sessionNode(geminiLinks)]),
    groupNode("Cursor", [sessionNode(cursorCopy)]),
    groupNode("Cline", [sessionNode(cline)]),
    groupNode("Copilot CLI", [sessionNode(copilot)]),
  ];

  const exists: LocationStatus = { kind: "exists" };
  const missing: LocationStatus = { kind: "missing" };
  const recognized = (format: string): StoreStatus => ({ kind: "recognized", format });

  return assemblePreviewPayload({
    now,
    rows,
    estimates,
    tree,
    projectNames: [
      "shop-api",
      "shop-web",
      "infra-automation",
      "docs-site",
      "media-pipeline",
      "ops-reports",
      "perf-lab",
      // The sessions without a working directory (Gemini CLI): the "unassigned" bucket.
      "",
    ],
    // Store formats in the wording of the adapters; every field above has its store here.
    sourceHealth: (healthFor, notFound) => [
      healthFor(
        "Hermes",
        6.4,
        "~/.hermes",
        [loc(home(".hermes"), DEFAULT_ORIGIN, "agent_root", exists)],
        [store(home(".hermes/state.db"), DEFAULT_ORIGIN, recognized("Hermes state.db (sessions table)"))],
      ),
      healthFor(
        "Codex",
        4.8,
        "~/.codex",
        [
          loc(home(".codex"), DEFAULT_ORIGIN, "agent_root", exists),
          loc(external("/synthetic/codex-home"), env("CODEX_HOME"), "agent_root", exists),
        ],
        [
          store(home(".codex/sessions"), DEFAULT_ORIGIN, recognized("Codex rollout JSONL files")),
          store(
            home(".codex/archived_sessions"),
            DEFAULT_ORIGIN,
            recognized("Codex rollout JSONL files"),
            "archived sessions (finished)",
          ),
          store(
            home(".codex/state_5.sqlite"),
            DEFAULT_ORIGIN,
            recognized("Codex state_5.sqlite (threads table)"),
          ),
          store(
            external("/synthetic/codex-home/sessions"),
            env("CODEX_HOME"),
            recognized("Codex rollout JSONL files"),
          ),
        ],
      ),
      healthFor(
        "Claude Code",
        12.1,
        "~/.claude",
        [loc(home(".claude"), DEFAULT_ORIGIN, "agent_root", exists)],
        [
          store(home(".claude/projects"), DEFAULT_ORIGIN, recognized("claude-code jsonl")),
          store(home(".claude/sessions"), DEFAULT_ORIGIN, recognized("claude-code session registry")),
        ],
      ),
      healthFor(
        "Grok",
        2.2,
        "~/.grok",
        [loc(home(".grok"), DEFAULT_ORIGIN, "agent_root", exists)],
        [
          store(
            home(".grok/sessions"),
            DEFAULT_ORIGIN,
            recognized("Grok Build sessions (updates.jsonl)"),
          ),
        ],
      ),
      notFound("T3 Code", 0.3, [loc(home(".t3/userdata"), DEFAULT_ORIGIN, "data_root", missing)]),
      healthFor(
        "OpenCode",
        3.2,
        "~/.local/share/opencode",
        [loc(home(".local/share/opencode"), PLATFORM_ORIGIN, "data_root", exists)],
        [
          store(
            home(".local/share/opencode/opencode.db"),
            PLATFORM_ORIGIN,
            recognized("OpenCode SQLite v2 (session_v2 table)"),
          ),
        ],
      ),
      healthFor(
        "Gemini CLI",
        2.6,
        "~/.gemini/tmp",
        [loc(home(".gemini/tmp"), DEFAULT_ORIGIN, "data_root", exists)],
        [store(home(".gemini/tmp"), DEFAULT_ORIGIN, recognized("gemini-cli chat json/jsonl"))],
      ),
      healthFor(
        "Cursor",
        1.9,
        "~/.config/Cursor/User",
        [loc(home(".config/Cursor/User"), PLATFORM_ORIGIN, "editor_user_root", exists)],
        [
          store(
            home(".config/Cursor/User/globalStorage/state.vscdb"),
            PLATFORM_ORIGIN,
            recognized("Cursor composerHeaders table (3.24+, experimental)"),
          ),
        ],
      ),
      healthFor(
        "Cline",
        1.4,
        "~/.cline/data",
        [
          loc(home(".cline/data"), DEFAULT_ORIGIN, "data_root", exists),
          loc(home(".config/Code/User"), PLATFORM_ORIGIN, "editor_user_root", missing),
        ],
        [
          store(
            home(".cline/data/sessions"),
            DEFAULT_ORIGIN,
            recognized("Cline v4 sessions (messages.json v1)"),
          ),
        ],
      ),
      notFound("Roo Code", 0.3, [
        loc(home(".config/Code/User"), PLATFORM_ORIGIN, "editor_user_root", missing),
      ]),
      notFound("Aider", 0.2, [
        loc(home(".aider/analytics.jsonl"), DEFAULT_ORIGIN, "analytics_file", missing),
      ]),
      healthFor(
        "Copilot CLI",
        1.1,
        "~/.copilot",
        [loc(home(".copilot"), DEFAULT_ORIGIN, "agent_root", exists)],
        [
          store(
            home(".copilot/session-state"),
            DEFAULT_ORIGIN,
            recognized("Copilot CLI session-state (events.jsonl)"),
          ),
        ],
      ),
      healthFor(
        "Antigravity",
        5.3,
        "~/.gemini/antigravity",
        [loc(home(".gemini/antigravity"), DEFAULT_ORIGIN, "data_root", exists)],
        [
          store(
            home(".gemini/antigravity/conversation_summaries.db"),
            DEFAULT_ORIGIN,
            recognized("antigravity summaries"),
          ),
          store(
            home(".gemini/antigravity/brain"),
            DEFAULT_ORIGIN,
            recognized("antigravity transcript logs"),
          ),
          store(
            home(".gemini/antigravity/conversations"),
            DEFAULT_ORIGIN,
            recognized("antigravity conversation databases"),
          ),
        ],
      ),
    ],
    warnings: [],
    environmentNotes: [],
    customLocations: {
      persistent: true,
      max_per_adapter: 8,
      adapters: Object.entries(CUSTOM_ROLES).map(([adapter_id, roles]) => ({
        adapter_id,
        roles,
        locations: [],
      })),
      notice: null,
    },
  });
}
