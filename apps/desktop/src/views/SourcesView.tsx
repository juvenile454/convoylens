import {
  AlertTriangle,
  Ban,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  CircleDashed,
  Copy,
  FolderPlus,
  Info,
  Maximize2,
  Minimize2,
  RefreshCw,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import {
  Fragment,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { DEFAULT_SOURCE_COLORS, formatCatalogAge } from "../lib/format";
import type {
  CustomLocationAdapter,
  CustomLocationsInfo,
  LocationChange,
  LocationOrigin,
  LocationReport,
  LocationRole,
  LocationStatus,
  PathRef,
  SourceHealth,
  StoreReport,
  StoreStatus,
  ViewPayload,
} from "../lib/types";

/** Add/remove handlers for custom locations (the backend opens the native dialog). */
export interface CustomLocationHandlers {
  onAddLocation?: (adapterId: string, role: LocationRole) => Promise<LocationChange>;
  onRemoveLocation?: (adapterId: string, path: string) => Promise<LocationChange>;
}

interface SourcesViewProps extends CustomLocationHandlers {
  payload: ViewPayload;
  appVersion?: string;
  refreshingPrices: boolean;
  focusSection?: { section: "warnings" | "pricing"; seq: number } | null;
  /** Called once a focus request was applied, so it is not replayed on the next mount. */
  onFocusHandled?: () => void;
  onRefreshPrices: () => void;
  onCopyReport: () => void;
}

/** Exact prefix emitted by crates/convoylens-adapters/src/grok.rs:213 */
export const GROK_MISSING_USAGE_PREFIX =
  "Grok token totals unknown (no turn_completed usage):";

export interface WarningGroupEntry {
  kind: "group";
  id: string;
  title: string;
  items: string[];
}

export interface WarningSingleEntry {
  kind: "single";
  id: string;
  message: string;
}

export type GroupedWarningEntry = WarningGroupEntry | WarningSingleEntry;

/**
 * Groups ONLY explicitly anchored known warning prefixes (such as Grok's missing
 * turn_completed usage notice) while preserving original order inside the group,
 * exact total count, and every unknown or altered wording as an individual entry.
 */
export function groupWarnings(warnings: readonly string[]): GroupedWarningEntry[] {
  const grokMissing: string[] = [];
  const entries: GroupedWarningEntry[] = [];
  let grokInsertedAt = -1;

  warnings.forEach((raw, idx) => {
    if (raw.startsWith(GROK_MISSING_USAGE_PREFIX)) {
      if (grokInsertedAt === -1) {
        grokInsertedAt = entries.length;
        // Placeholder slot keeps first-seen position in the warning list
        entries.push({
          kind: "single",
          id: `grok-slot-${idx}`,
          message: raw,
        });
      }
      grokMissing.push(raw);
    } else {
      entries.push({
        kind: "single",
        id: `warn-${idx}`,
        message: raw,
      });
    }
  });

  if (grokMissing.length >= 2 && grokInsertedAt !== -1) {
    entries[grokInsertedAt] = {
      kind: "group",
      id: "grok-missing-usage",
      title: `Grok · ${grokMissing.length} warnings about missing usage`,
      items: grokMissing,
    };
  }

  return entries;
}

function pctCell(part: number, whole: number): string {
  if (whole === 0) return "—";
  return `${((part / whole) * 100).toFixed(1)}%`;
}

function sourceUsageTier(h: SourceHealth): number {
  if (h.sessions > 0 || h.live > 0) return 0;
  if (h.detected) return 1;
  return 2;
}

export function sortSourceHealth(items: readonly SourceHealth[]): SourceHealth[] {
  return items
    .map((item, idx) => ({ item, idx, tier: sourceUsageTier(item) }))
    .sort((a, b) => {
      if (a.tier !== b.tier) return a.tier - b.tier;
      if (a.tier === 0 && b.item.sessions !== a.item.sessions) {
        return b.item.sessions - a.item.sessions;
      }
      return a.idx - b.idx;
    })
    .map((entry) => entry.item);
}

/** Local display of a search location or store path: `~/rel` inside the home, full path outside. */
export function formatPathRef(ref: PathRef): string {
  if (ref.kind === "home") return ref.rel === "" ? "~" : `~/${ref.rel}`;
  return ref.path;
}

/** Origin label: `Default`, `Platform`, `Env NAME` (variable name only) or `Custom`. */
export function originLabel(origin: LocationOrigin): string {
  switch (origin.kind) {
    case "default":
      return "Default";
    case "platform_default":
      return "Platform";
    case "env":
      return `Env ${origin.name}`;
    case "custom":
      return "Custom";
  }
}

type Tone = "ok" | "muted" | "warn" | "error";

export interface StatusView {
  tone: Tone;
  label: string;
  /** Format, expectation, reason or detail that qualifies the label. */
  detail: string | null;
}

export function locationStatusView(status: LocationStatus, origin?: LocationOrigin): StatusView {
  switch (status.kind) {
    case "exists":
      return { tone: "ok", label: "Exists", detail: null };
    case "missing":
      // A user-chosen location that is missing needs attention; a missing default
      // location is normal (the agent is simply not installed there).
      return { tone: origin?.kind === "custom" ? "warn" : "muted", label: "Missing", detail: null };
    case "rejected":
      return { tone: "error", label: "Rejected", detail: status.reason };
  }
}

export function storeStatusView(status: StoreStatus): StatusView {
  switch (status.kind) {
    case "recognized":
      return { tone: "ok", label: "Recognized", detail: status.format };
    case "recognized_empty":
      return {
        tone: "muted",
        label: "Empty",
        detail: `${status.format} · no sessions`,
      };
    case "unknown_format":
      return {
        tone: "warn",
        label: "Unknown format",
        detail: `expected ${status.expected}`,
      };
    case "unreadable":
      return { tone: "warn", label: "Unreadable", detail: status.detail };
    case "rejected":
      return { tone: "error", label: "Rejected", detail: status.reason };
  }
}

/** Stores whose status needs attention (warn or error tone). */
export function storeIssueCount(stores: readonly StoreReport[]): number {
  return stores.filter((s) => {
    const tone = storeStatusView(s.status).tone;
    return tone === "warn" || tone === "error";
  }).length;
}

/**
 * Search locations that need attention: refused ones and user-chosen ones that are
 * missing. A missing default location is not an issue.
 */
export function locationIssueCount(locations: readonly LocationReport[]): number {
  return locations.filter((l) => {
    const tone = locationStatusView(l.status, l.origin).tone;
    return tone === "warn" || tone === "error";
  }).length;
}

/** Everything of one adapter that needs attention: rejected locations plus store problems. */
export function sourceIssueCount(health: SourceHealth): number {
  return locationIssueCount(health.locations) + storeIssueCount(health.stores);
}

/**
 * All source issues of a payload: the one count behind the toggle hints, the warnings-card hint
 * and the status bar.
 */
export function totalSourceIssues(sourceHealth: readonly SourceHealth[]): number {
  return sourceHealth.reduce((n, h) => n + sourceIssueCount(h), 0);
}

/**
 * Split a path for a middle ellipsis: the head may be shortened, the tail (last component with
 * its separator) stays visible because it usually tells two long paths apart.
 */
export function splitPathForEllipsis(text: string): { head: string; tail: string } {
  const trimmed = text.replace(/[\\/]+$/, "");
  const cut = Math.max(trimmed.lastIndexOf("/"), trimmed.lastIndexOf("\\"));
  if (cut <= 0) return { head: text, tail: "" };
  return { head: text.slice(0, cut), tail: text.slice(cut) };
}

const ROLE_LABEL: Record<LocationRole, string> = {
  agent_root: "Agent folder",
  data_root: "Data folder",
  sqlite_dir: "Database folder",
  sqlite_file: "Database file",
  analytics_file: "Analytics log file",
  editor_user_root: "Editor user folder",
};

/** Short name of a location role (search locations and custom locations). */
export function roleLabel(role: LocationRole): string {
  return ROLE_LABEL[role];
}

const ROLE_HINT: Record<LocationRole, string> = {
  agent_root: "Folder equivalent to the agent's home folder.",
  data_root: "Folder equivalent to the agent's data folder.",
  sqlite_dir: "Folder that holds the agent's SQLite database.",
  sqlite_file: "A single SQLite database file of the agent.",
  analytics_file: "A single analytics log file of the agent.",
  editor_user_root: "An editor's user folder (with globalStorage and workspaceStorage).",
};

const ADAPTER_ROLE_HINT: Record<string, Partial<Record<LocationRole, string>>> = {
  "claude-code": { agent_root: "Folder equivalent to ~/.claude (like CLAUDE_CONFIG_DIR)." },
  codex: {
    agent_root: "Folder equivalent to ~/.codex (like CODEX_HOME).",
    sqlite_dir: "Folder holding Codex's state_<N>.sqlite (like CODEX_SQLITE_HOME).",
  },
  grok: { agent_root: "Folder equivalent to ~/.grok (like GROK_HOME)." },
  "copilot-cli": { agent_root: "Folder equivalent to ~/.copilot (like COPILOT_HOME)." },
  aider: { analytics_file: "An Aider analytics log file (like AIDER_ANALYTICS_LOG)." },
  "t3-code": { data_root: "Folder equivalent to ~/.t3, holding userdata (like T3CODE_HOME)." },
  hermes: { agent_root: "Folder equivalent to ~/.hermes (a Hermes home or profile)." },
  opencode: {
    data_root: "Folder equivalent to OpenCode's data folder (e.g. on Linux ~/.local/share/opencode).",
    sqlite_file: "An OpenCode database file, like the file OPENCODE_DB points to.",
  },
  "gemini-cli": { data_root: "Folder equivalent to ~/.gemini/tmp." },
  antigravity: { data_root: "Folder equivalent to ~/.gemini/antigravity." },
  cursor: {
    editor_user_root: "Cursor's user folder (e.g. on Linux ~/.config/Cursor/User).",
  },
  cline: {
    agent_root: "Folder equivalent to ~/.cline (like CLINE_DIR).",
    data_root: "Folder equivalent to ~/.cline/data.",
    sqlite_dir: "Folder equivalent to ~/.cline/data/db (holds sessions.db).",
    editor_user_root: "An editor's user folder (e.g. on Linux ~/.config/Code/User).",
  },
  "roo-code": {
    data_root: "Roo Code's custom storage folder (holds tasks).",
    editor_user_root: "An editor's user folder (e.g. on Linux ~/.config/Code/User).",
  },
};

/** Short name and explanation of a custom-location role for one adapter. */
export function customRoleText(
  adapterId: string,
  role: LocationRole,
): { label: string; hint: string } {
  return {
    label: ROLE_LABEL[role],
    hint: ADAPTER_ROLE_HINT[adapterId]?.[role] ?? ROLE_HINT[role],
  };
}

const TONE_CLASS: Record<Tone, string> = {
  ok: "text-[var(--state-running)]",
  muted: "text-[var(--text-2)]",
  warn: "text-[var(--state-warn)]",
  error: "text-[var(--state-error)]",
};

function StatusIcon({ tone, label }: { tone: Tone; label: string }) {
  const cls = "h-3.5 w-3.5 shrink-0";
  if (tone === "ok") return <CheckCircle2 className={cls} aria-hidden="true" />;
  if (tone === "warn") return <AlertTriangle className={cls} aria-hidden="true" />;
  if (tone === "error") return <Ban className={cls} aria-hidden="true" />;
  return <CircleDashed className={cls} aria-hidden="true" data-label={label} />;
}

/**
 * Status label (+ detail). The wrapper is `display: contents`, so icon/label and detail are
 * separate items of the surrounding flex row and wrap one by one; the origin chip can never be
 * left alone on its line (900 px).
 */
function StatusBadge({ view }: { view: StatusView }) {
  return (
    <span className="contents" data-status-badge="">
      <span
        className={`flex items-center gap-1 text-[length:var(--font-meta)] font-medium ${TONE_CLASS[view.tone]}`}
      >
        <StatusIcon tone={view.tone} label={view.label} />
        <span>{view.label}</span>
      </span>
      {view.detail && (
        <span className="font-mono-num min-w-0 text-[length:var(--font-meta)] text-[var(--text-2)] [overflow-wrap:anywhere]">
          {view.detail}
        </span>
      )}
    </span>
  );
}

/**
 * Path with a middle ellipsis when it does not fit: the head is shortened, the last component
 * stays visible (it usually tells two long paths apart). The full text is always the tooltip.
 * A truncated path gets a 24 px "Show full path" button (native button, global focus ring);
 * the expanded path wraps and shows everything. Truncation is re-measured on resize, but not
 * while expanded, so the button cannot vanish under the keyboard focus.
 */
function PathText({ pathRef }: { pathRef: PathRef }) {
  const text = formatPathRef(pathRef);
  const { head, tail } = splitPathForEllipsis(text);
  const id = useId();
  const headRef = useRef<HTMLSpanElement>(null);
  const tailRef = useRef<HTMLSpanElement>(null);
  const [truncated, setTruncated] = useState(false);
  const [expanded, setExpanded] = useState(false);

  useLayoutEffect(() => {
    if (expanded) return;
    const measure = () => {
      const over = (el: HTMLElement | null) => el !== null && el.scrollWidth > el.clientWidth;
      setTruncated(over(headRef.current) || over(tailRef.current));
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    if (headRef.current) observer.observe(headRef.current);
    if (tailRef.current) observer.observe(tailRef.current);
    return () => observer.disconnect();
  }, [text, expanded]);

  return (
    <span className="flex min-h-6 min-w-0 max-w-full items-center gap-2" data-path-row="">
      <span
        id={id}
        title={text}
        data-path-kind={pathRef.kind}
        data-truncated={truncated && !expanded ? "true" : "false"}
        data-expanded={expanded ? "true" : "false"}
        className="font-mono-num flex min-w-0 max-w-full text-[length:var(--font-meta)] text-[var(--text-1)]"
      >
        {expanded ? (
          <span className="min-w-0 whitespace-normal [overflow-wrap:anywhere]">{text}</span>
        ) : (
          <>
            <span ref={headRef} className="min-w-0 truncate" data-path-part="head">
              {head}
            </span>
            {tail && (
              <span
                ref={tailRef}
                className="max-w-full shrink-0 truncate"
                data-path-part="tail"
              >
                {tail}
              </span>
            )}
          </>
        )}
      </span>
      {(truncated || expanded) && (
        <button
          type="button"
          aria-expanded={expanded}
          aria-describedby={id}
          title={expanded ? "Hide full path" : "Show full path"}
          onClick={() => setExpanded((v) => !v)}
          className="flex h-6 min-h-[24px] w-6 min-w-[24px] shrink-0 items-center justify-center rounded border border-[var(--border-control)] bg-[var(--bg-raised)] text-[var(--text-2)] hover:border-[var(--border-control-hi)] hover:text-[var(--text-1)]"
        >
          {expanded ? (
            <Minimize2 className="h-3.5 w-3.5" aria-hidden="true" />
          ) : (
            <Maximize2 className="h-3.5 w-3.5" aria-hidden="true" />
          )}
          <span className="sr-only">{expanded ? "Hide full path" : "Show full path"}</span>
        </button>
      )}
    </span>
  );
}

function MetaChip({ children, mono = false }: { children: string; mono?: boolean }) {
  return (
    <span
      className={`${mono ? "font-mono-num " : ""}rounded border border-[var(--border-subtle)] bg-[var(--bg-app)] px-1.5 py-0.5 text-[length:var(--font-meta)] text-[var(--text-2)]`}
    >
      {children}
    </span>
  );
}

function LocationRow({ loc }: { loc: LocationReport }) {
  return (
    <li className="flex flex-col gap-1.5 py-1.5">
      <PathText pathRef={loc.path} />
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
        <MetaChip mono={loc.origin.kind === "env"}>{originLabel(loc.origin)}</MetaChip>
        <span className="text-[length:var(--font-meta)] text-[var(--text-3)]">
          {roleLabel(loc.role)}
        </span>
        <StatusBadge view={locationStatusView(loc.status, loc.origin)} />
      </div>
    </li>
  );
}

function StoreRow({ store }: { store: StoreReport }) {
  return (
    <li className="flex flex-col gap-1.5 py-1.5">
      <PathText pathRef={store.path} />
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
        <MetaChip mono={store.origin.kind === "env"}>{originLabel(store.origin)}</MetaChip>
        <StatusBadge view={storeStatusView(store.status)} />
      </div>
      {store.note && (
        <p className="text-[length:var(--font-meta)] text-[var(--text-3)] [overflow-wrap:anywhere]">
          Note: {store.note}
        </p>
      )}
    </li>
  );
}

function locationsPanelId(key: string): string {
  return `sources-locations-${key.replace(/[^A-Za-z0-9_-]/g, "-")}`;
}

/** Search locations and stores of one adapter (also shown for adapters that were not detected). */
export function SourceLocationsPanel({
  health,
  id,
  custom,
  customInfo,
  onAddLocation,
  onRemoveLocation,
}: {
  health: SourceHealth;
  id: string;
  /** Custom-location support of this adapter (absent: section not shown). */
  custom?: CustomLocationAdapter;
  customInfo?: CustomLocationsInfo;
} & CustomLocationHandlers) {
  return (
    <div
      id={id}
      role="group"
      aria-label={`${health.source} search locations and stores`}
      className="grid grid-cols-1 gap-x-6 gap-y-3 rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-app)] px-3 py-2 @[47.5rem]:grid-cols-2"
    >
      <section className="min-w-0">
        <h3 className="text-[length:var(--font-table)] font-semibold text-[var(--text-1)]">
          Search locations ({health.locations.length})
        </h3>
        {health.locations.length === 0 ? (
          <p className="mt-1 text-[length:var(--font-meta)] text-[var(--text-3)]">
            No search locations reported for this adapter.
          </p>
        ) : (
          <ul className="mt-0.5 divide-y divide-[var(--border-subtle)]/60">
            {health.locations.map((loc, i) => (
              <LocationRow key={`${i}-${formatPathRef(loc.path)}`} loc={loc} />
            ))}
          </ul>
        )}
      </section>
      <section className="min-w-0">
        <h3 className="text-[length:var(--font-table)] font-semibold text-[var(--text-1)]">
          Stores found ({health.stores.length})
        </h3>
        {health.stores.length === 0 ? (
          <p className="mt-1 text-[length:var(--font-meta)] text-[var(--text-3)]">
            {health.locations.length === 0
              ? "No stores found."
              : "No stores found at the searched locations."}
          </p>
        ) : (
          <ul className="mt-0.5 divide-y divide-[var(--border-subtle)]/60">
            {health.stores.map((store, i) => (
              <StoreRow key={`${i}-${formatPathRef(store.path)}`} store={store} />
            ))}
          </ul>
        )}
      </section>
      {custom && customInfo && (
        <CustomLocationsSection
          health={health}
          custom={custom}
          info={customInfo}
          onAddLocation={onAddLocation}
          onRemoveLocation={onRemoveLocation}
        />
      )}
    </div>
  );
}

type CustomMessage = { tone: "ok" | "error"; text: string } | null;

/**
 * User-chosen locations of one adapter: list with Remove, `Add location…` (with a role choice
 * when the adapter accepts more than one kind of location) and the outcome of the last action.
 * The backend opens the native dialog and validates the path; this view never sends a path
 * except the stored one for Remove.
 */
function CustomLocationsSection({
  health,
  custom,
  info,
  onAddLocation,
  onRemoveLocation,
}: {
  health: SourceHealth;
  custom: CustomLocationAdapter;
  info: CustomLocationsInfo;
} & CustomLocationHandlers) {
  const headingId = useId();
  const chooserId = useId();
  const [chooserOpen, setChooserOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<CustomMessage>(null);
  const addRef = useRef<HTMLButtonElement>(null);
  const firstRoleRef = useRef<HTMLButtonElement>(null);
  const roles = custom.roles;
  const count = custom.locations.length;
  const atLimit = count >= info.max_per_adapter;

  useEffect(() => {
    if (chooserOpen) firstRoleRef.current?.focus();
  }, [chooserOpen]);

  // Focus goes back to `Add location…` once an add/remove has finished. The button is disabled
  // while the native dialog is open, so the focus can only move after the re-render that
  // enables it again.
  const refocusAddRef = useRef(false);
  useEffect(() => {
    if (!busy && refocusAddRef.current) {
      refocusAddRef.current = false;
      addRef.current?.focus();
    }
  }, [busy]);

  if (roles.length === 0) {
    // Only reachable for an adapter the backend does not offer custom locations for (every
    // registered adapter has a role). Same separator as the list.
    return (
      <section
        className="min-w-0 border-t border-[var(--border-subtle)]/60 pt-2 @[47.5rem]:col-span-2"
        aria-labelledby={headingId}
      >
        <h3
          id={headingId}
          className="text-[length:var(--font-table)] font-semibold text-[var(--text-1)]"
        >
          Custom locations
        </h3>
        <p className="mt-1 text-[length:var(--font-meta)] text-[var(--text-3)]">
          Custom locations are not supported for {health.source}. ConvoyLens reads only its
          default and environment-variable locations.
        </p>
      </section>
    );
  }

  const run = async (action: () => Promise<LocationChange> | undefined, verb: string) => {
    const pending = action();
    if (!pending) return;
    refocusAddRef.current = true;
    setBusy(true);
    setMessage(null);
    try {
      const change = await pending;
      if (change.status === "added") {
        setMessage({ tone: "ok", text: "Location added. Sources were scanned again." });
      } else if (change.status === "removed") {
        setMessage({ tone: "ok", text: "Location removed. Sources were scanned again." });
      } else if (change.status === "rejected") {
        setMessage({ tone: "error", text: `Not ${verb}: ${change.reason}.` });
      }
    } catch {
      setMessage({ tone: "error", text: "Custom locations could not be updated." });
    } finally {
      setBusy(false);
    }
  };

  const pickRole = (role: LocationRole) => {
    setChooserOpen(false);
    void run(() => onAddLocation?.(custom.adapter_id, role), "added").then(() =>
      addRef.current?.focus(),
    );
  };

  const statusFor = (display: PathRef): LocationStatus | null => {
    const text = formatPathRef(display);
    const found = health.locations.find(
      (l) => l.origin.kind === "custom" && formatPathRef(l.path) === text,
    );
    return found ? found.status : null;
  };

  return (
    <section
      className="min-w-0 border-t border-[var(--border-subtle)]/60 pt-2 @[47.5rem]:col-span-2"
      aria-labelledby={headingId}
    >
      <h3
        id={headingId}
        className="text-[length:var(--font-table)] font-semibold text-[var(--text-1)]"
      >
        Custom locations ({count} of {info.max_per_adapter})
      </h3>
      <p
        className={`mt-0.5 text-[length:var(--font-meta)] ${
          info.persistent ? "text-[var(--text-3)]" : "text-[var(--state-warn)]"
        }`}
        data-testid="custom-locations-storage"
      >
        For data in a non-standard place. ConvoyLens only reads these locations;{" "}
        {info.persistent
          ? "the path is kept in settings.json on this device."
          : "the path is not saved (memory mode) and is used in this session only."}
      </p>
      {count > 0 && (
        <ul className="mt-1 divide-y divide-[var(--border-subtle)]/60">
          {custom.locations.map((loc) => {
            const status = statusFor(loc.display);
            const text = customRoleText(custom.adapter_id, loc.role);
            return (
              <li key={loc.path} className="flex flex-col gap-1.5 py-1.5">
                <PathText pathRef={loc.display} />
                <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
                  <MetaChip>{text.label}</MetaChip>
                  {status && (
                    <StatusBadge view={locationStatusView(status, { kind: "custom" })} />
                  )}
                  <button
                    type="button"
                    disabled={busy || !onRemoveLocation}
                    onClick={() =>
                      void run(
                        () => onRemoveLocation?.(custom.adapter_id, loc.path),
                        "removed",
                      ).then(() => addRef.current?.focus())
                    }
                    className="ml-auto flex min-h-[24px] items-center gap-1 rounded border border-[var(--border-control)] bg-[var(--bg-raised)] px-1.5 text-[length:var(--font-meta)] text-[var(--text-2)] hover:border-[var(--border-control-hi)] hover:text-[var(--text-1)] disabled:cursor-not-allowed disabled:opacity-60"
                  >
                    <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                    <span>Remove</span>
                    <span className="sr-only"> {formatPathRef(loc.display)}</span>
                  </button>
                </div>
                <p className="text-[length:var(--font-meta)] text-[var(--text-3)]">{text.hint}</p>
              </li>
            );
          })}
        </ul>
      )}
      <div className="mt-2 flex flex-wrap items-center gap-2">
        <button
          ref={addRef}
          type="button"
          disabled={busy || atLimit || !onAddLocation}
          aria-expanded={roles.length > 1 ? chooserOpen : undefined}
          aria-controls={roles.length > 1 && chooserOpen ? chooserId : undefined}
          onClick={() => {
            setMessage(null);
            if (roles.length === 1) pickRole(roles[0]);
            else setChooserOpen((v) => !v);
          }}
          className="relative flex min-h-[24px] items-center gap-1 rounded border border-[var(--border-control)] bg-[var(--bg-raised)] px-2 text-[length:var(--font-meta)] font-medium text-[var(--text-1)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-selected)] disabled:cursor-not-allowed disabled:opacity-60"
        >
          <FolderPlus className="h-3.5 w-3.5" aria-hidden="true" />
          <span>{busy ? "Waiting for the dialog…" : "Add location…"}</span>
          <span className="sr-only"> for {health.source}</span>
        </button>
        {roles.length === 1 && count === 0 && (
          <span className="text-[length:var(--font-meta)] text-[var(--text-3)]">
            {customRoleText(custom.adapter_id, roles[0]).hint}
          </span>
        )}
        {atLimit && (
          <span className="text-[length:var(--font-meta)] text-[var(--text-2)]">
            Limit of {info.max_per_adapter} reached.
          </span>
        )}
      </div>
      {chooserOpen && roles.length > 1 && (
        <div
          id={chooserId}
          role="group"
          aria-label={`Location type for ${health.source}`}
          className="mt-2 max-w-xl rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] p-2"
          onKeyDown={(e) => {
            if (e.key === "Escape") {
              setChooserOpen(false);
              addRef.current?.focus();
            }
          }}
        >
          <p className="text-[length:var(--font-meta)] font-medium text-[var(--text-1)]">
            What do you want to add?
          </p>
          <ul className="mt-1 flex flex-col gap-1">
            {roles.map((role, i) => {
              const text = customRoleText(custom.adapter_id, role);
              return (
                <li key={role}>
                  <button
                    ref={i === 0 ? firstRoleRef : undefined}
                    type="button"
                    onClick={() => pickRole(role)}
                    className="flex min-h-[24px] w-full flex-col items-start rounded border border-[var(--border-subtle)] bg-[var(--bg-app)] px-2 py-1 text-left hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-selected)]"
                  >
                    <span className="text-[length:var(--font-meta)] font-medium text-[var(--text-1)]">
                      {text.label}…
                    </span>
                    <span className="text-[length:var(--font-meta)] text-[var(--text-2)]">
                      {text.hint}
                    </span>
                  </button>
                </li>
              );
            })}
          </ul>
          <button
            type="button"
            onClick={() => {
              setChooserOpen(false);
              addRef.current?.focus();
            }}
            className="mt-1.5 min-h-[24px] rounded border border-[var(--border-control)] px-2 text-[length:var(--font-meta)] text-[var(--text-2)] hover:text-[var(--text-1)]"
          >
            Cancel
          </button>
        </div>
      )}
      {message?.tone === "error" && (
        <p
          role="alert"
          className="mt-2 flex items-start gap-1 text-[length:var(--font-meta)] text-[var(--state-error)]"
        >
          <Ban className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <span>{message.text}</span>
        </p>
      )}
      <p role="status" className="mt-1 text-[length:var(--font-meta)] text-[var(--text-2)]">
        {message?.tone === "ok" ? message.text : ""}
      </p>
    </section>
  );
}

function LocationsToggle({
  health,
  open,
  panelId,
  onToggle,
}: {
  health: SourceHealth;
  open: boolean;
  panelId: string;
  onToggle: () => void;
}) {
  const issues = sourceIssueCount(health);
  return (
    <button
      type="button"
      aria-expanded={open}
      aria-controls={open ? panelId : undefined}
      onClick={onToggle}
      className="relative flex min-h-[24px] min-w-[24px] items-center gap-1 whitespace-nowrap rounded border border-[var(--border-control)] bg-[var(--bg-raised)] px-1.5 text-[length:var(--font-meta)] text-[var(--text-2)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-selected)] hover:text-[var(--text-1)]"
    >
      {open ? (
        <ChevronDown className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
      ) : (
        <ChevronRight className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
      )}
      <span>
        Locations ({health.locations.length}) · Stores ({health.stores.length})
      </span>
      {issues > 0 && (
        <>
          <span>·</span>
          <AlertTriangle
            className="h-3.5 w-3.5 shrink-0 text-[var(--state-warn)]"
            aria-hidden="true"
          />
          <span>
            {issues} {issues === 1 ? "issue" : "issues"}
          </span>
        </>
      )}
      <span className="sr-only"> for {health.source}</span>
    </button>
  );
}

export function SourcesView({
  payload,
  appVersion,
  refreshingPrices,
  focusSection = null,
  onFocusHandled,
  onRefreshPrices,
  onCopyReport,
  onAddLocation,
  onRemoveLocation,
}: SourcesViewProps) {
  const [notDetectedOpen, setNotDetectedOpen] = useState(false);
  const [openWarningGroups, setOpenWarningGroups] = useState<Record<string, boolean>>({});
  const [expandedRowDetails, setExpandedRowDetails] = useState<Record<string, boolean>>({});
  const [openLocations, setOpenLocations] = useState<Record<string, boolean>>({});
  const toggleLocations = (key: string) =>
    setOpenLocations((prev) => ({ ...prev, [key]: !prev[key] }));

  const warningsSectionRef = useRef<HTMLElement>(null);
  const warningsHeadingRef = useRef<HTMLHeadingElement>(null);
  const pricingSectionRef = useRef<HTMLElement>(null);
  const pricingHeadingRef = useRef<HTMLHeadingElement>(null);
  const lastFocusSeqRef = useRef(0);

  // Jump + focus target heading ONLY when focusSection.seq increments (also works on repeated clicks inside Sources)
  useEffect(() => {
    if (!focusSection || focusSection.seq <= lastFocusSeqRef.current) return;
    lastFocusSeqRef.current = focusSection.seq;
    const sectionEl =
      focusSection.section === "warnings" ? warningsSectionRef.current : pricingSectionRef.current;
    const headingEl =
      focusSection.section === "warnings" ? warningsHeadingRef.current : pricingHeadingRef.current;
    sectionEl?.scrollIntoView?.({ behavior: "smooth", block: "start" });
    headingEl?.focus?.({ preventScroll: true });
    onFocusHandled?.();
  }, [focusSection, onFocusHandled]);

  const sortedHealth = useMemo(
    () => sortSourceHealth(payload.source_health),
    [payload.source_health],
  );
  const detectedAdapters = useMemo(
    () => sortedHealth.filter((h) => h.detected || h.sessions > 0 || h.live > 0),
    [sortedHealth],
  );
  const undetectedAdapters = useMemo(
    () => sortedHealth.filter((h) => !h.detected && h.sessions === 0 && h.live === 0),
    [sortedHealth],
  );
  // Issues inside the collapsed "Not detected" section stay visible in its header,
  // so the status-bar count always points to something marked on screen.
  const undetectedIssues = useMemo(
    () => totalSourceIssues(undetectedAdapters),
    [undetectedAdapters],
  );
  const groupedWarnings = useMemo(() => groupWarnings(payload.warnings), [payload.warnings]);
  const sourceIssues = useMemo(
    () => totalSourceIssues(payload.source_health),
    [payload.source_health],
  );
  const customInfo = payload.custom_locations;
  // The memory-mode notice has its own banner; do not repeat it as a note.
  const environmentNotes = payload.environment_notes.filter(
    (note) => !customInfo?.notice || note !== customInfo.notice,
  );
  const customFor = (h: SourceHealth): CustomLocationAdapter | undefined =>
    h.adapter_id === null
      ? undefined
      : customInfo?.adapters.find((a) => a.adapter_id === h.adapter_id);
  const panelFor = (h: SourceHealth, panelId: string) => (
    <SourceLocationsPanel
      health={h}
      id={panelId}
      custom={customFor(h)}
      customInfo={customInfo}
      onAddLocation={onAddLocation}
      onRemoveLocation={onRemoveLocation}
    />
  );

  const { model_count, age_days, stale } = payload.pricing_status;
  const catalogLoaded = model_count > 0;
  const pricingStatusBadge = !catalogLoaded
    ? {
        label: "Estimates off",
        cls: "border-[var(--border-subtle)] bg-[var(--bg-raised)] text-[var(--text-2)]",
      }
    : stale
      ? {
          label: `Stale (${age_days !== null ? `${age_days.toFixed(1)}d` : "old"})`,
          cls: "border-[var(--state-warn)]/40 bg-[var(--state-warn-bg)] text-[var(--state-warn)]",
        }
      : {
          label: `${model_count} models loaded`,
          cls: "border-[var(--border-subtle)] bg-[var(--bg-raised)] text-[var(--text-1)]",
        };

  return (
    <div className="@container relative min-h-0 flex-1 overflow-y-auto bg-[var(--bg-app)] p-4 @[47.5rem]:p-5">
      <div className="mx-auto flex max-w-6xl flex-col gap-5 pb-4">
        {/* Top bar */}
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <div className="flex items-center gap-2">
              <h1 className="text-[length:var(--font-title)] font-semibold text-[var(--text-1)]">
                Sources &amp; Adapter Diagnostics
              </h1>
              {appVersion && (
                <span className="font-mono-num rounded border border-[var(--border-subtle)] bg-[var(--bg-raised)] px-1.5 py-0.5 text-[length:var(--font-meta)] text-[var(--text-3)]">
                  v{appVersion}
                </span>
              )}
            </div>
            <p className="mt-0.5 text-[length:var(--font-meta)] text-[var(--text-3)]">
              {detectedAdapters.length} of {payload.source_health.length} adapters detected · Total
              scan{" "}
              <span className="font-mono-num text-[var(--text-1)]">
                {payload.total_duration_ms.toFixed(1)} ms
              </span>
            </p>
          </div>

          <button
            type="button"
            onClick={onCopyReport}
            className="flex min-h-[32px] items-center gap-1.5 rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-3 text-[length:var(--font-table)] font-medium text-[var(--text-1)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-selected)]"
          >
            <Copy className="h-3.5 w-3.5" aria-hidden="true" />
            <span>Copy Diagnostics Report</span>
          </button>
        </div>

        {/* Fail-closed memory mode caused by a custom location: how to resolve it */}
        {customInfo?.notice && (
          <div
            role="status"
            data-testid="custom-location-notice"
            className="flex items-start gap-2.5 rounded-[var(--radius-md)] border border-[var(--state-warn)]/45 bg-[var(--state-warn-bg)] px-4 py-3 text-[length:var(--font-table)] text-[var(--text-1)]"
          >
            <AlertTriangle
              className="mt-0.5 h-4 w-4 shrink-0 text-[var(--state-warn)]"
              aria-hidden="true"
            />
            <div>
              <span className="font-medium">Memory mode (custom location): </span>
              {customInfo.notice}
            </div>
          </div>
        )}

        {/* Actionable Top Row: Collection Warnings + OpenRouter Price Catalog (before Not Detected) */}
        <div className="grid grid-cols-1 items-start gap-4 @[48.75rem]:grid-cols-2">
          {/* Warnings section — always present so Warning Jump has a valid focusable target even at 0 */}
          <section
            ref={warningsSectionRef}
            aria-labelledby="sources-warnings-heading"
            className={`rounded-[var(--radius-md)] border bg-[var(--bg-panel)] p-4 ${
              payload.warnings.length > 0
                ? "border-[var(--state-warn)]/45"
                : "border-[var(--border-subtle)]"
            }`}
          >
            <div className="flex items-center justify-between gap-2">
              <h2
                id="sources-warnings-heading"
                ref={warningsHeadingRef}
                tabIndex={-1}
                className="flex items-center gap-2 rounded-[var(--radius-sm)] text-[length:var(--font-heading)] font-semibold text-[var(--text-1)] focus-visible:outline-2 focus-visible:outline-[var(--focus-ring)]"
              >
                {payload.warnings.length > 0 && (
                  <AlertTriangle
                    className="h-4 w-4 shrink-0 text-[var(--state-warn)]"
                    aria-hidden="true"
                  />
                )}
                <span>Collection Warnings ({payload.warnings.length})</span>
              </h2>
            </div>

            {payload.warnings.length === 0 ? (
              <p className="mt-2 text-[length:var(--font-table)] text-[var(--text-3)]">
                No warnings recorded during the latest collection pass.
              </p>
            ) : (
              <div className="mt-2.5 flex max-h-56 flex-col gap-1.5 overflow-y-auto pr-0.5">
                {groupedWarnings.map((entry) => {
                  if (entry.kind === "group") {
                    const isOpen = openWarningGroups[entry.id] ?? false;
                    return (
                      <div
                        key={entry.id}
                        className="rounded-[var(--radius-sm)] border border-[var(--state-warn)]/35 bg-[var(--state-warn-bg)]"
                      >
                        <button
                          type="button"
                          aria-expanded={isOpen}
                          onClick={() =>
                            setOpenWarningGroups((prev) => ({
                              ...prev,
                              [entry.id]: !isOpen,
                            }))
                          }
                          className="flex w-full items-center justify-between gap-2 px-2.5 py-1.5 text-left text-[length:var(--font-meta)] font-medium text-[var(--state-warn)] hover:brightness-110"
                        >
                          <span className="flex min-w-0 items-center gap-1.5">
                            {isOpen ? (
                              <ChevronDown className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                            ) : (
                              <ChevronRight className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                            )}
                            <span className="truncate">{entry.title}</span>
                          </span>
                          <span className="shrink-0 text-[length:var(--font-meta)] underline">
                            {isOpen ? "Hide details" : "Show details"}
                          </span>
                        </button>
                        {isOpen && (
                          <ul className="flex flex-col gap-1 border-t border-[var(--state-warn)]/25 px-2.5 py-2 font-mono-num text-[length:var(--font-meta)] text-[var(--text-2)]">
                            {entry.items.map((msg, i) => (
                              <li key={i} className="[overflow-wrap:anywhere]">
                                {msg}
                              </li>
                            ))}
                          </ul>
                        )}
                      </div>
                    );
                  }
                  return (
                    <div
                      key={entry.id}
                      className="[overflow-wrap:anywhere] rounded-[var(--radius-sm)] border border-[var(--state-warn)]/30 bg-[var(--state-warn-bg)] px-2.5 py-1.5 font-mono-num text-[length:var(--font-meta)] text-[var(--state-warn)]"
                    >
                      {entry.message}
                    </div>
                  );
                })}
              </div>
            )}
            {/* The same count as the toggle hints and the status bar. */}
            {sourceIssues > 0 && (
              <p
                data-testid="source-issues-hint"
                className="mt-1.5 flex items-start gap-1.5 text-[length:var(--font-meta)] text-[var(--state-warn)]"
              >
                <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span>
                  {sourceIssues}{" "}
                  {sourceIssues === 1 ? "location or store needs" : "locations or stores need"}{" "}
                  attention: see the sources marked with an issue below.
                </span>
              </p>
            )}
          </section>

          {/* OpenRouter Price Catalog — SOLE network trigger in ConvoyLens */}
          <section
            ref={pricingSectionRef}
            aria-labelledby="sources-pricing-heading"
            className="rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)] p-4"
          >
            <div className="flex flex-wrap items-start justify-between gap-2">
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  <h2
                    id="sources-pricing-heading"
                    ref={pricingHeadingRef}
                    tabIndex={-1}
                    className="rounded-[var(--radius-sm)] text-[length:var(--font-heading)] font-semibold text-[var(--text-1)] focus-visible:outline-2 focus-visible:outline-[var(--focus-ring)]"
                  >
                    OpenRouter Price Catalog
                  </h2>
                  <span
                    className={`rounded border px-1.5 py-0.5 text-[length:var(--font-meta)] font-medium ${pricingStatusBadge.cls}`}
                  >
                    {pricingStatusBadge.label}
                  </span>
                </div>
                <p className="mt-1 text-[length:var(--font-meta)] text-[var(--text-3)]">
                  Optional public rate table fetched from OpenRouter on demand only. This is the
                  sole network request in ConvoyLens and runs only when you click Refresh Prices.
                </p>
              </div>
              <button
                type="button"
                disabled={refreshingPrices}
                onClick={onRefreshPrices}
                className="flex min-h-[32px] shrink-0 items-center gap-1.5 rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-3 text-[length:var(--font-table)] font-medium text-[var(--text-1)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-selected)] disabled:cursor-not-allowed disabled:opacity-50"
              >
                <RefreshCw
                  className={`h-3.5 w-3.5 ${refreshingPrices ? "animate-spin" : ""}`}
                  aria-hidden="true"
                />
                <span>{refreshingPrices ? "Refreshing…" : "Refresh Prices"}</span>
              </button>
            </div>

            <div className="mt-3 flex flex-col gap-1 text-[length:var(--font-meta)]">
              {!catalogLoaded ? (
                <p className="text-[var(--text-2)]">
                  Recorded costs are unaffected. Some context limits may be unavailable.
                </p>
              ) : (
                <div className="flex flex-wrap items-center gap-x-4 gap-y-1 font-mono-num">
                  <span className="text-[var(--text-1)]">{model_count} models</span>
                  <span className={stale ? "text-[var(--state-warn)]" : "text-[var(--text-3)]"}>
                    {age_days !== null
                      ? `Updated ${formatCatalogAge(age_days)}${stale ? " · refresh recommended" : ""}`
                      : "Loaded locally"}
                  </span>
                  {payload.estimated_cost_rows === 0 && payload.total_sessions > 0 && (
                    <span className="text-[var(--text-3)]">
                      Catalog loaded · no matching model prices in current filter
                    </span>
                  )}
                </div>
              )}
            </div>
          </section>
        </div>

        {/* Detected Adapters Table (responsive: secondary ratios move into expandable details on narrow width) */}
        <section className="overflow-hidden rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)]">
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-4 py-2.5">
            <h2 className="text-[length:var(--font-heading)] font-semibold text-[var(--text-1)]">
              Detected Sources ({detectedAdapters.length})
            </h2>
            <span className="text-[length:var(--font-meta)] text-[var(--text-3)]">
              Sessions = all collected sessions, independent of period and filters · Parents =
              sessions with parent ref / all · Resolved = resolved refs / sessions with parent ref
            </span>
          </div>

          {detectedAdapters.length === 0 ? (
            <p className="px-4 py-6 text-center text-[length:var(--font-table)] text-[var(--text-3)]">
              No local agent stores were detected on this machine. Expand &ldquo;Not detected&rdquo;
              below to inspect checked adapter locations.
            </p>
          ) : (
            <table className="w-full border-collapse text-left text-[length:var(--font-table)]">
              <thead>
                <tr className="border-b border-[var(--border-subtle)] bg-[var(--bg-raised)]/60 text-[length:var(--font-meta)] font-medium text-[var(--text-3)]">
                  <th className="px-3.5 py-2">Adapter</th>
                  <th className="px-3.5 py-2 text-right">Sessions</th>
                  <th className="px-3.5 py-2 text-right">Tokens %</th>
                  <th className="hidden px-3.5 py-2 text-right @[51.25rem]:table-cell">Titles %</th>
                  <th
                    className="hidden px-3.5 py-2 text-right @[51.25rem]:table-cell"
                    title="Share of sessions carrying a parent reference (with_parent / sessions)"
                  >
                    Parents
                  </th>
                  <th
                    className="hidden px-3.5 py-2 text-right @[51.25rem]:table-cell"
                    title="Share of parent references resolved to an existing session (parent_resolved / with_parent)"
                  >
                    Resolved
                  </th>
                  <th className="hidden px-3.5 py-2 text-right @[57.5rem]:table-cell">Context %</th>
                  <th className="px-3.5 py-2 text-right">Live</th>
                  <th className="px-3.5 py-2 text-right">Latency</th>
                </tr>
              </thead>
              <tbody>
                {detectedAdapters.map((h) => {
                  const color = h.accent_color ?? DEFAULT_SOURCE_COLORS[h.source] ?? "#8e9db2";
                  const detailsOpen = expandedRowDetails[h.source] ?? false;
                  const locKey = h.adapter_id ?? h.source;
                  const locOpen = openLocations[locKey] ?? false;
                  const locPanelId = locationsPanelId(locKey);
                  return (
                    <Fragment key={h.source}>
                      <tr className="border-b border-[var(--border-subtle)]/50 align-top hover:bg-[var(--bg-hover)]/50">
                        <td className="px-3.5 py-2.5">
                          <div className="flex items-start gap-2">
                            <span
                              className="mt-1 h-2.5 w-2.5 shrink-0 rounded-[2px]"
                              style={{ backgroundColor: color }}
                            />
                            <div className="min-w-0">
                              <div className="flex flex-wrap items-center gap-1.5">
                                <span className="font-medium text-[var(--text-1)]">{h.source}</span>
                                <button
                                  type="button"
                                  aria-expanded={detailsOpen}
                                  onClick={() =>
                                    setExpandedRowDetails((p) => ({
                                      ...p,
                                      [h.source]: !detailsOpen,
                                    }))
                                  }
                                  className="min-h-[24px] rounded border border-[var(--border-subtle)] bg-[var(--bg-raised)] px-1.5 text-[length:var(--font-meta)] text-[var(--text-3)] hover:text-[var(--text-1)] @[57.5rem]:hidden"
                                >
                                  {detailsOpen ? "Less" : "Details"}
                                </button>
                              </div>
                              {h.detail && (
                                <div className="font-mono-num mt-0.5 break-all text-[length:var(--font-meta)] text-[var(--text-3)]">
                                  {h.detail}
                                </div>
                              )}
                              <div className="mt-1.5 flex">
                                <LocationsToggle
                                  health={h}
                                  open={locOpen}
                                  panelId={locPanelId}
                                  onToggle={() => toggleLocations(locKey)}
                                />
                              </div>
                              {detailsOpen && (
                                <dl className="mt-2 grid grid-cols-2 gap-x-3 gap-y-1 rounded bg-[var(--bg-raised)] p-2 font-mono-num text-[length:var(--font-meta)] @[57.5rem]:hidden">
                                  <dt className="text-[var(--text-3)]">Titles</dt>
                                  <dd className="text-right text-[var(--text-2)]">
                                    {pctCell(h.with_title, h.sessions)} ({h.with_title}/{h.sessions}
                                    )
                                  </dd>
                                  <dt className="text-[var(--text-3)]">Parents</dt>
                                  <dd className="text-right text-[var(--text-2)]">
                                    {pctCell(h.with_parent, h.sessions)} ({h.with_parent}/
                                    {h.sessions})
                                  </dd>
                                  <dt className="text-[var(--text-3)]">Resolved</dt>
                                  <dd className="text-right text-[var(--text-2)]">
                                    {pctCell(h.parent_resolved, h.with_parent)} ({h.parent_resolved}
                                    /{h.with_parent})
                                  </dd>
                                  <dt className="text-[var(--text-3)]">Context</dt>
                                  <dd className="text-right text-[var(--text-2)]">
                                    {pctCell(h.with_context, h.sessions)} ({h.with_context}/
                                    {h.sessions})
                                  </dd>
                                </dl>
                              )}
                            </div>
                          </div>
                        </td>
                        <td className="font-mono-num px-3.5 py-2.5 text-right text-[var(--text-1)]">
                          {h.sessions}
                        </td>
                        <td
                          className="font-mono-num px-3.5 py-2.5 text-right text-[var(--text-2)]"
                          title={`${h.with_tokens} of ${h.sessions} sessions with token counts`}
                        >
                          {pctCell(h.with_tokens, h.sessions)}
                        </td>
                        <td
                          className="font-mono-num hidden px-3.5 py-2.5 text-right text-[var(--text-2)] @[51.25rem]:table-cell"
                          title={`${h.with_title} of ${h.sessions} sessions with title`}
                        >
                          {pctCell(h.with_title, h.sessions)}
                        </td>
                        <td
                          className="font-mono-num hidden px-3.5 py-2.5 text-right text-[var(--text-2)] @[51.25rem]:table-cell"
                          title={`${h.with_parent} of ${h.sessions} sessions have a parent reference`}
                        >
                          <div>{pctCell(h.with_parent, h.sessions)}</div>
                          <div className="text-[length:var(--font-meta)] text-[var(--text-3)]">
                            {h.with_parent}/{h.sessions}
                          </div>
                        </td>
                        <td
                          className="font-mono-num hidden px-3.5 py-2.5 text-right text-[var(--text-2)] @[51.25rem]:table-cell"
                          title={`${h.parent_resolved} of ${h.with_parent} parent references resolved`}
                        >
                          <div>{pctCell(h.parent_resolved, h.with_parent)}</div>
                          {h.with_parent > 0 && (
                            <div className="text-[length:var(--font-meta)] text-[var(--text-3)]">
                              {h.parent_resolved}/{h.with_parent}
                            </div>
                          )}
                        </td>
                        <td
                          className="font-mono-num hidden px-3.5 py-2.5 text-right text-[var(--text-2)] @[57.5rem]:table-cell"
                          title={`${h.with_context} of ${h.sessions} sessions report context usage`}
                        >
                          {pctCell(h.with_context, h.sessions)}
                        </td>
                        <td className="font-mono-num px-3.5 py-2.5 text-right">
                          <span
                            className={
                              h.live > 0 ? "text-[var(--state-running)]" : "text-[var(--text-3)]"
                            }
                          >
                            {h.live}
                          </span>
                        </td>
                        <td className="font-mono-num px-3.5 py-2.5 text-right text-[var(--text-2)]">
                          {h.duration_ms !== null ? `${h.duration_ms.toFixed(1)} ms` : "—"}
                        </td>
                      </tr>
                      {locOpen && (
                        <tr className="border-b border-[var(--border-subtle)]/50">
                          <td colSpan={9} className="px-4 pb-3 pt-0">
                            {panelFor(h, locPanelId)}
                          </td>
                        </tr>
                      )}
                    </Fragment>
                  );
                })}
              </tbody>
            </table>
          )}
        </section>

        {/* Collapsible Not Detected Adapters Section */}
        {undetectedAdapters.length > 0 && (
          <section className="overflow-hidden rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)]">
            <button
              type="button"
              aria-expanded={notDetectedOpen}
              onClick={() => setNotDetectedOpen((v) => !v)}
              className="flex w-full items-center justify-between px-4 py-2.5 text-left hover:bg-[var(--bg-hover)]"
            >
              <span className="flex items-center gap-2 text-[length:var(--font-table)] font-medium text-[var(--text-2)]">
                {notDetectedOpen ? (
                  <ChevronDown className="h-4 w-4 text-[var(--text-3)]" aria-hidden="true" />
                ) : (
                  <ChevronRight className="h-4 w-4 text-[var(--text-3)]" aria-hidden="true" />
                )}
                <span>Not detected ({undetectedAdapters.length})</span>
                {undetectedIssues > 0 && (
                  <span className="flex items-center gap-1 text-[length:var(--font-meta)] font-normal">
                    <span aria-hidden="true">·</span>
                    <AlertTriangle
                      className="h-3.5 w-3.5 shrink-0 text-[var(--state-warn)]"
                      aria-hidden="true"
                    />
                    <span>
                      {undetectedIssues} {undetectedIssues === 1 ? "issue" : "issues"}
                    </span>
                  </span>
                )}
              </span>
              <span className="text-[length:var(--font-meta)] text-[var(--text-3)]">
                {notDetectedOpen ? "Collapse" : "Show checked adapters"}
              </span>
            </button>

            {notDetectedOpen && (
              <div className="divide-y divide-[var(--border-subtle)]/50 border-t border-[var(--border-subtle)]">
                {undetectedAdapters.map((h) => {
                  const color = h.accent_color ?? DEFAULT_SOURCE_COLORS[h.source] ?? "#8e9db2";
                  const locKey = h.adapter_id ?? h.source;
                  const locOpen = openLocations[locKey] ?? false;
                  const locPanelId = locationsPanelId(locKey);
                  return (
                    <div key={h.source}>
                      <div className="flex flex-wrap items-center justify-between gap-2 px-4 py-2 text-[length:var(--font-meta)]">
                        <div className="flex min-w-0 items-center gap-2">
                          <span
                            className="h-2 w-2 shrink-0 rounded-[2px] opacity-60"
                            style={{ backgroundColor: color }}
                          />
                          <span className="font-medium text-[var(--text-2)]">{h.source}</span>
                          {h.detail && (
                            <span className="font-mono-num truncate text-[length:var(--font-meta)] text-[var(--text-3)]">
                              · {h.detail}
                            </span>
                          )}
                        </div>
                        <div className="flex shrink-0 items-center gap-2">
                          <LocationsToggle
                            health={h}
                            open={locOpen}
                            panelId={locPanelId}
                            onToggle={() => toggleLocations(locKey)}
                          />
                          <span className="font-mono-num shrink-0 text-[length:var(--font-meta)] text-[var(--text-3)]">
                            {h.duration_ms !== null ? `${h.duration_ms.toFixed(1)} ms` : "—"}
                          </span>
                        </div>
                      </div>
                      {locOpen && (
                        <div className="px-4 pb-3">
                          {panelFor(h, locPanelId)}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </section>
        )}

        {/* Environment Notes */}
        {environmentNotes.length > 0 && (
          <section className="rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)] p-4">
            <div className="flex items-center gap-2">
              <Info className="h-4 w-4 text-[var(--text-3)]" aria-hidden="true" />
              <h2 className="text-[length:var(--font-heading)] font-semibold text-[var(--text-1)]">
                Environment Notes
              </h2>
            </div>
            <ul className="mt-2 flex flex-col gap-1.5 text-[length:var(--font-table)] text-[var(--text-2)]">
              {environmentNotes.map((note, i) => (
                <li
                  key={i}
                  className="rounded-[var(--radius-sm)] border border-[var(--border-subtle)] bg-[var(--bg-app)] px-3 py-1.5"
                >
                  {note}
                </li>
              ))}
            </ul>
          </section>
        )}

        {/* Privacy Guarantee Banner */}
        <div className="flex items-start gap-2.5 rounded-[var(--radius-md)] border border-[var(--border-subtle)] bg-[var(--bg-panel)] px-4 py-3 text-[length:var(--font-table)] text-[var(--text-2)]">
          <ShieldCheck
            className="mt-0.5 h-4 w-4 shrink-0 text-[var(--state-running)]"
            aria-hidden="true"
          />
          <div>
            <span className="font-medium text-[var(--text-1)]">
              Strict Read-Only &amp; Privacy Mode:
            </span>{" "}
            Every Rust adapter deserializes only allowlisted metadata and numeric counters. Prompts,
            message bodies, system prompts, and credentials are never retained, cached, or exported.
          </div>
        </div>
      </div>
    </div>
  );
}
