export type Status = "active" | "recent" | "idle" | "ended" | "unknown";
export type Relation = "subagent" | "continuation" | "fork";
export type CostScope = "own" | "tree";
export type Period = "live" | "1h" | "24h" | "7d" | "custom" | "all";
export type GroupBy = "source" | "project" | "none";
export type NodeKind = "group" | "project" | "profile" | "chain" | "bundle" | "session";
export type MainView = "sessions" | "projects" | "analytics" | "sources";

export interface ModelUsage {
  model: string;
  input_tokens: number | null;
  output_tokens: number | null;
  cache_read_tokens: number | null;
  cache_write_tokens: number | null;
  reasoning_tokens: number | null;
  api_call_count: number | null;
  cost_usd: number | null;
  cost_kind: string | null;
}

export interface SessionLink {
  kind: string;
  id: string;
}

export interface ResolvedLink {
  kind: string;
  target_id: string;
}

export interface RateLimit {
  used_percent: number;
  window_minutes: number | null;
  resets_at: number | null;
  plan: string | null;
}

export type UsageBucket = [number, number];

export interface Session {
  id: string;
  parent_id: string | null;
  source: string;
  profile: string;
  model: string | null;
  title: string | null;
  updated_at: number | null;
  status: Status;

  input_tokens: number | null;
  output_tokens: number | null;
  cache_read_tokens: number | null;
  cache_write_tokens: number | null;
  context_tokens: number | null;
  context_limit: number | null;

  cost_usd: number | null;
  cost_kind: string | null;
  evidence: string;
  path: string;

  model_usage: ModelUsage[] | null;
  mixed_model: boolean;

  relation: Relation | null;
  root_id: string | null;
  started_at: number | null;
  ended_at: number | null;
  live: boolean | null;
  agent_type: string | null;
  agent_name: string | null;
  task_label: string | null;
  channel: string | null;
  cwd: string | null;
  git_branch: string | null;
  project: string | null;
  message_count: number | null;
  tool_call_count: number | null;
  api_call_count: number | null;
  reasoning_tokens: number | null;
  api_seconds: number | null;
  tool_seconds: number | null;
  lines_added: number | null;
  lines_removed: number | null;
  files_touched: number | null;
  error_count: number | null;
  cancel_count: number | null;
  compaction_count: number | null;
  reasoning_effort: string | null;
  permission_mode: string | null;
  client_version: string | null;
  cost_scope: CostScope | null;
  total_tokens_reported: number | null;
  usage_buckets: UsageBucket[] | null;
  links: SessionLink[] | null;
  rate_limit: RateLimit | null;
}

export interface AdapterDiscovery {
  id: string;
  display_name: string;
  accent_color: string;
  detected: boolean;
  session_count: number;
  duration_ms: number;
  detail: string | null;
}

export interface ViewState {
  search: string;
  period: Period;
  custom_hours?: number | null;
  source: string;
  project: string | null;
  model: string | null;
  channel: string | null;
  group_by: GroupBy;
}

export interface LayoutSettings {
  v: number;
  sidebar: boolean;
  inspector: boolean;
  inspector_width: number;
  timeline_height: number;
}

export interface AppSettings {
  view: ViewState;
  show_task_labels: boolean;
  timeline: boolean;
  timeline_window: number;
  notify: boolean;
  sort: [string, boolean];
  columns: Record<string, number>;
  layout: LayoutSettings;
  ui_scale: number;
  compact: boolean;
  model_aliases?: Record<string, string>;
  /**
   * Custom agent locations as stored in settings.json. Read-only for the frontend: the backend
   * ignores this field in `save_settings_cmd` (add/remove only via `pick_agent_location` /
   * `remove_agent_location`).
   */
  agent_locations?: Record<string, { path: string; role: LocationRole }[]>;
}

export interface NodeStats {
  sessions: number;
  active: number;
  live: number;
  recent: number;
  subagents: number;
  subagents_running: number;
  own_tokens: number | null;
  subtree_tokens: number | null;
  measurable: number;
  latest: number | null;
  earliest: number | null;
}

export interface TreeNode {
  iid: string;
  kind: NodeKind;
  key: string;
  row: Session | null;
  children: TreeNode[];
  stats: NodeStats;
  context: boolean;
  orphan: boolean;
  segment: [number, number] | null;
  title: string | null;
}

export interface FacetEntry {
  name: string;
  count: number;
}

export interface FacetCounts {
  period: Record<string, number>;
  source: Record<string, number>;
  project: FacetEntry[];
  channel: FacetEntry[];
  model: FacetEntry[];
}

export interface TokenBreakdown {
  fresh_input: number;
  unclassified_input: number;
  cache_read: number;
  cache_write: number;
  output: number;
  total: number;
  cache_share: number | null;
  cache_fraction: number | null;
  measurable: number;
  cache_measurable: number;
  count: number;
}

export interface CostSummary {
  total_usd: number | null;
  rows_with_cost: number;
  total_rows: number;
}

export interface DailyPoint {
  date: string;
  by_source: Record<string, number>;
}

export interface DailySeriesResult {
  days: DailyPoint[];
  attributed_sources: string[];
}

export interface HeatmapResult {
  grid: number[][];
  attributed_sources: string[];
  active_cells: number;
  total_tokens: number;
}

/** Path of a search location or store: home-relative, or absolute outside the home. */
export type PathRef = { kind: "home"; rel: string } | { kind: "external"; path: string };

/** Where a search location came from (environment variables by name only). */
export type LocationOrigin =
  | { kind: "default" }
  | { kind: "platform_default" }
  | { kind: "env"; name: string }
  | { kind: "custom" };

export type LocationRole =
  | "agent_root"
  | "data_root"
  | "sqlite_dir"
  | "sqlite_file"
  | "analytics_file"
  | "editor_user_root";

export type LocationStatus =
  | { kind: "exists" }
  | { kind: "missing" }
  | { kind: "rejected"; reason: string };

export interface LocationReport {
  path: PathRef;
  origin: LocationOrigin;
  role: LocationRole;
  status: LocationStatus;
}

export type StoreStatus =
  | { kind: "recognized"; format: string }
  | { kind: "recognized_empty"; format: string }
  | { kind: "unknown_format"; expected: string }
  | { kind: "unreadable"; detail: string }
  | { kind: "rejected"; reason: string };

export interface StoreReport {
  path: PathRef;
  origin: LocationOrigin;
  status: StoreStatus;
  note: string | null;
}

export interface SourceHealth {
  /** Stable adapter ID; null for sources that only appear through sessions. */
  adapter_id: string | null;
  source: string;
  detected: boolean;
  accent_color: string | null;
  sessions: number;
  with_tokens: number;
  with_title: number;
  with_parent: number;
  parent_resolved: number;
  with_context: number;
  live: number;
  duration_ms: number | null;
  detail: string | null;
  /** Search locations with origin and status (local view only). */
  locations: LocationReport[];
  /** Stores found, with their status. */
  stores: StoreReport[];
}

export interface PricingStatus {
  model_count: number;
  age_days: number | null;
  stale: boolean;
}

export interface ProjectSummary {
  name: string;
  display_path: string | null;
  sessions: number;
  subagents: number;
  running: number;
  open: number;
  sources: string[];
  models: string[];
  breakdown: TokenBreakdown;
  cost_usd: number | null;
  estimated_cost_usd: number | null;
  lines_added: number | null;
  lines_removed: number | null;
  latest: number | null;
  /** Wrappers counted here whose wrapped session is in another project (see `lib/accounting`). */
  cross_project_wraps: CrossProjectWrap[];
}

export interface CrossProjectWrap {
  target_projects: string[];
  tokens: number | null;
}

export interface ViewPayload {
  collected_at: number;
  total_duration_ms: number;
  fingerprint: string;
  total_sessions: number;
  running_count: number;
  open_count: number;
  filtered_count: number;
  filtered_subagents: number;
  outside_period_hits: number;
  tree: TreeNode[];
  projects: ProjectSummary[];
  facets: FacetCounts;
  breakdown: TokenBreakdown;
  cost_summary: CostSummary;
  estimated_cost_usd: number | null;
  estimated_cost_rows: number;
  hourly_tokens: number[];
  bucket_coverage: [number, number];
  daily_series: DailySeriesResult;
  heatmap: HeatmapResult;
  links: Record<string, ResolvedLink[]>;
  estimates: Record<string, number>;
  burn_rates: Record<string, number>;
  source_health: SourceHealth[];
  source_colors: Record<string, string>;
  warnings: string[];
  environment_notes: string[];
  pricing_status: PricingStatus;
  doctor_text: string;
  /** Custom agent locations; absent in older payloads and test fixtures. */
  custom_locations?: CustomLocationsInfo;
}

/** A user-chosen agent location (local view; never exported). */
export interface CustomLocationView {
  /** Stored path, the argument of `remove_agent_location`. */
  path: string;
  /** Display form (`~/…` inside the home). */
  display: PathRef;
  role: LocationRole;
}

export interface CustomLocationAdapter {
  adapter_id: string;
  /** Roles a custom location may have for this adapter; empty = not supported. */
  roles: LocationRole[];
  locations: CustomLocationView[];
}

export interface CustomLocationsInfo {
  /** `false` in memory mode: changes apply to this session only. */
  persistent: boolean;
  max_per_adapter: number;
  adapters: CustomLocationAdapter[];
  /** Memory mode because a custom location overlaps the data folder: how to resolve it. */
  notice: string | null;
}

/** Result of `pick_agent_location` / `remove_agent_location`; reasons never contain a path. */
export type LocationChange =
  | { status: "added" }
  | { status: "removed" }
  | { status: "cancelled" }
  | { status: "rejected"; reason: string };
