import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { CommandPalette } from "./components/CommandPalette";
import { DrawerPanel } from "./components/DrawerPanel";
import { EmptyStatePanel, StaleSnapshotBanner } from "./components/EmptyStatePanel";
import { Inspector } from "./components/Inspector";
import { SessionTree, type SortColumn, type TreeJumpRequest } from "./components/SessionTree";
import { ShortcutsModal } from "./components/ShortcutsModal";
import { Sidebar } from "./components/Sidebar";
import { StatusBar } from "./components/StatusBar";
import { SummaryRow } from "./components/SummaryRow";
import { Timeline } from "./components/Timeline";
import { Topbar } from "./components/Topbar";
import {
  exportView,
  getAppVersion,
  getSettings,
  isTauri,
  listenSessionsUpdated,
  pickAgentLocation,
  queryView,
  refreshPrices,
  removeAgentLocation,
  saveSettings,
  setLivePaused,
} from "./lib/api";
import {
  resolveViewEmptyState,
  sanitizeErrorMessage,
  shouldSuppressTimeline,
} from "./lib/emptyState";
import { type ActiveOverlay, computeWorkspaceLayout } from "./lib/layout";
import { rootFontSizePercent } from "./lib/scale";
import {
  buildSyntheticPreviewPayload,
  syntheticPreviewAdd,
  syntheticPreviewScenario,
} from "./lib/syntheticPreview";
import type {
  AppSettings,
  LocationChange,
  LocationRole,
  MainView,
  TreeNode,
  ViewPayload,
  ViewState,
} from "./lib/types";
import { AnalyticsView } from "./views/AnalyticsView";
import { ProjectsView } from "./views/ProjectsView";
import { SourcesView, totalSourceIssues } from "./views/SourcesView";

const DEFAULT_SETTINGS: AppSettings = {
  view: {
    search: "",
    period: "24h",
    source: "all",
    project: null,
    model: null,
    channel: null,
    group_by: "source",
  },
  show_task_labels: true,
  timeline: true,
  timeline_window: 21_600,
  notify: false,
  sort: ["latest", true],
  columns: {},
  layout: {
    v: 2,
    sidebar: true,
    inspector: true,
    inspector_width: 368,
    timeline_height: 208,
  },
  ui_scale: 1.0,
  compact: false,
  model_aliases: {},
};

const SORT_COLS: SortColumn[] = ["title", "model", "latest", "duration", "sub", "tokens", "context"];
const FOCUS_REFRESH_COOLDOWN_MS = 2_500;

/**
 * Sort column digit for Alt/⌥+1…7. On macOS, Option+digit yields a special character in
 * `e.key`, so the physical key (`e.code`) is checked first.
 */
function altSortDigit(e: KeyboardEvent): number | null {
  const fromCode = /^Digit([1-7])$/.exec(e.code ?? "");
  if (fromCode) return Number(fromCode[1]);
  return e.key >= "1" && e.key <= "7" && e.key.length === 1 ? Number(e.key) : null;
}
const SEARCH_DEBOUNCE_MS = 150;

function indexNodes(nodes: TreeNode[]): Map<string, TreeNode> {
  const map = new Map<string, TreeNode>();
  const stack = [...nodes];
  while (stack.length) {
    const n = stack.pop()!;
    map.set(n.iid, n);
    if (n.row && !map.has(n.row.id)) map.set(n.row.id, n);
    for (const c of n.children) stack.push(c);
  }
  return map;
}

function isEditableElement(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || target.isContentEditable;
}

export interface AppProps {
  /** Optional controlled workspace size for deterministic layout tests. */
  testContainerSize?: { width: number; height: number };
}

export default function App({ testContainerSize }: AppProps = {}) {
  const inTauri = isTauri();
  // Browser preview only: `?preview=review` selects the SYNTHETIC review scenario,
  // `?preview=showcase` the one for documentation screenshots (status-bar badge, no banner).
  const [previewScenario] = useState(() =>
    syntheticPreviewScenario(typeof window === "undefined" ? "" : window.location.search),
  );
  const [settings, setSettings] = useState<AppSettings>(DEFAULT_SETTINGS);
  const [settingsLoaded, setSettingsLoaded] = useState(!inTauri);
  const [searchInput, setSearchInput] = useState(DEFAULT_SETTINGS.view.search);
  const [appVersion, setAppVersion] = useState<string>("0.1.0");
  const [activeView, setActiveView] = useState<MainView>("sessions");
  const [payload, setPayload] = useState<ViewPayload | null>(() =>
    inTauri ? null : buildSyntheticPreviewPayload(previewScenario),
  );
  const [payloadView, setPayloadView] = useState<ViewState | null>(() =>
    inTauri ? null : DEFAULT_SETTINGS.view,
  );
  const [loadError, setLoadError] = useState<string | null>(null);
  const [selectedIid, setSelectedIid] = useState<string | null>(null);
  // In-memory tree expansion state (survives view switches & refreshes, never persisted to disk)
  const [treeOpenMap, setTreeOpenMap] = useState<Record<string, boolean>>({});
  const [treeExpandedLimits, setTreeExpandedLimits] = useState<Record<string, boolean>>({});
  const [treeJumpRequest, setTreeJumpRequest] = useState<TreeJumpRequest | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [refreshingPrices, setRefreshingPrices] = useState(false);
  const [livePaused, setLivePausedState] = useState(false);
  const [livePulse, setLivePulse] = useState(false);
  const [liveNowSec, setLiveNowSec] = useState(() => Date.now() / 1000);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [activeOverlay, setActiveOverlay] = useState<ActiveOverlay>("none");
  const [timelineTempOpen, setTimelineTempOpen] = useState(false);
  const [customPeriodRequestSeq, setCustomPeriodRequestSeq] = useState(0);
  const [searchExpandSeq, setSearchExpandSeq] = useState(0);
  const [sourcesFocusSection, setSourcesFocusSection] = useState<{
    section: "warnings" | "pricing";
    seq: number;
  } | null>(null);
  const [toast, setToast] = useState<string | null>(null);
  const [measuredSize, setMeasuredSize] = useState<{ width: number; height: number }>(() =>
    testContainerSize ?? { width: 1480, height: 880 },
  );

  const shellRef = useRef<HTMLDivElement>(null);
  const dockedSidebarWrapRef = useRef<HTMLDivElement>(null);
  const dockedInspectorWrapRef = useRef<HTMLDivElement>(null);
  const filtersTriggerRef = useRef<HTMLButtonElement>(null);
  const detailsTriggerRef = useRef<HTMLButtonElement>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const projectSearchInputRef = useRef<HTMLInputElement>(null);
  const toastTimer = useRef<number | null>(null);
  // In-flight guard: repeated export or price-refresh clicks must never stack IPC calls.
  const exportingRef = useRef(false);
  const refreshingPricesRef = useRef(false);
  const pulseTimer = useRef<number | null>(null);
  const saveTimer = useRef<number | null>(null);
  const searchTimer = useRef<number | null>(null);
  const settingsDirtyRef = useRef(false);
  const requestSeqRef = useRef(0);
  const inFlightVisibleRef = useRef(0);
  const lastFocusRefreshRef = useRef(0);
  // One-shot navigation requests: monotonic across remounts and consumed after handling,
  // so returning to a view never replays an old jump or focus request.
  const jumpSeqRef = useRef(0);
  const focusSeqRef = useRef(0);
  const livePausedRef = useRef(livePaused);
  livePausedRef.current = livePaused;
  // Until persisted settings are known, no collection or export may run with default
  // (label-visible, unfiltered) settings.
  const settingsLoadedRef = useRef(settingsLoaded);
  settingsLoadedRef.current = settingsLoaded;

  const updateSettings = useCallback((updater: (prev: AppSettings) => AppSettings) => {
    settingsDirtyRef.current = true;
    setSettings(updater);
  }, []);

  const triggerLivePulse = useCallback(() => {
    setLivePulse(true);
    if (pulseTimer.current) window.clearTimeout(pulseTimer.current);
    pulseTimer.current = window.setTimeout(() => setLivePulse(false), 650);
  }, []);

  const showToast = useCallback((msg: string) => {
    setToast(msg);
    if (toastTimer.current) window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(null), 3000);
  }, []);

  // Measure stable outer shell container (never inside resized panels) to prevent resize loops
  useLayoutEffect(() => {
    if (testContainerSize) {
      setMeasuredSize((prev) =>
        prev.width === testContainerSize.width && prev.height === testContainerSize.height
          ? prev
          : testContainerSize,
      );
      return;
    }
    const el = shellRef.current;
    if (!el) return;
    const sync = () => {
      const w = Math.round(el.clientWidth);
      const h = Math.round(el.clientHeight);
      if (w <= 0 || h <= 0) return;
      setMeasuredSize((prev) => (prev.width === w && prev.height === h ? prev : { width: w, height: h }));
    };
    sync();
    if (typeof ResizeObserver !== "undefined") {
      const ro = new ResizeObserver(sync);
      ro.observe(el);
      return () => ro.disconnect();
    }
    window.addEventListener("resize", sync);
    return () => window.removeEventListener("resize", sync);
  }, [testContainerSize]);

  const layout = useMemo(
    () =>
      computeWorkspaceLayout({
        activeView,
        containerWidth: measuredSize.width,
        containerHeight: measuredSize.height,
        uiScale: settings.ui_scale,
        prefs: {
          sidebar: settings.layout.sidebar,
          inspector: settings.layout.inspector,
          inspectorWidth: settings.layout.inspector_width,
          timeline: settings.timeline,
          timelineHeight: settings.layout.timeline_height,
        },
        activeOverlay,
        timelineTempOpen,
      }),
    [
      activeView,
      measuredSize.width,
      measuredSize.height,
      settings.ui_scale,
      settings.layout.sidebar,
      settings.layout.inspector,
      settings.layout.inspector_width,
      settings.timeline,
      settings.layout.timeline_height,
      activeOverlay,
      timelineTempOpen,
    ],
  );

  // Close transient overlays cleanly on view switch or when the corresponding panel can dock again
  useEffect(() => {
    setActiveOverlay("none");
  }, [activeView]);

  useEffect(() => {
    if (activeOverlay === "filters" && layout.canDockSidebar) setActiveOverlay("none");
    if (activeOverlay === "inspector" && layout.canDockInspector) setActiveOverlay("none");
  }, [activeOverlay, layout.canDockSidebar, layout.canDockInspector]);

  useEffect(() => {
    if (!layout.timelineAutoCollapsed && timelineTempOpen) {
      setTimelineTempOpen(false);
    }
  }, [layout.timelineAutoCollapsed, timelineTempOpen]);

  // If a docked panel unmounts due to shrinking while holding focus, transfer focus to its visible opener
  const prevSidebarDockedRef = useRef(layout.sidebarMode === "docked");
  const prevInspectorDockedRef = useRef(layout.inspectorMode === "docked");
  useEffect(() => {
    const wasSidebarDocked = prevSidebarDockedRef.current;
    const isSidebarDocked = layout.sidebarMode === "docked";
    prevSidebarDockedRef.current = isSidebarDocked;
    if (wasSidebarDocked && !isSidebarDocked && !layout.canDockSidebar) {
      if (
        document.activeElement === document.body ||
        (dockedSidebarWrapRef.current && dockedSidebarWrapRef.current.contains(document.activeElement))
      ) {
        filtersTriggerRef.current?.focus();
      }
    }

    const wasInspectorDocked = prevInspectorDockedRef.current;
    const isInspectorDocked = layout.inspectorMode === "docked";
    prevInspectorDockedRef.current = isInspectorDocked;
    if (wasInspectorDocked && !isInspectorDocked && !layout.canDockInspector) {
      if (
        document.activeElement === document.body ||
        (dockedInspectorWrapRef.current && dockedInspectorWrapRef.current.contains(document.activeElement))
      ) {
        detailsTriggerRef.current?.focus();
      }
    }
  }, [layout.sidebarMode, layout.inspectorMode, layout.canDockSidebar, layout.canDockInspector]);

  // Modal-safe panel & overlay toggles (no modal chains; temporary toggles never write settings)
  const openPalette = useCallback(() => {
    setShortcutsOpen(false);
    setActiveOverlay("none");
    setPaletteOpen(true);
  }, []);

  const openShortcuts = useCallback(() => {
    setPaletteOpen(false);
    setActiveOverlay("none");
    setShortcutsOpen(true);
  }, []);

  const handleToggleSidebar = useCallback(() => {
    if (activeView === "sources") return;
    if (layout.canDockSidebar) {
      updateSettings((p) => ({
        ...p,
        layout: { ...p.layout, sidebar: !p.layout.sidebar },
      }));
    } else {
      setPaletteOpen(false);
      setShortcutsOpen(false);
      setActiveOverlay((cur) => (cur === "filters" ? "none" : "filters"));
    }
  }, [activeView, layout.canDockSidebar, updateSettings]);

  const handleToggleInspector = useCallback(() => {
    if (activeView !== "sessions") return;
    if (layout.canDockInspector) {
      updateSettings((p) => ({
        ...p,
        layout: { ...p.layout, inspector: !p.layout.inspector },
      }));
    } else {
      setPaletteOpen(false);
      setShortcutsOpen(false);
      setActiveOverlay((cur) => (cur === "inspector" ? "none" : "inspector"));
    }
  }, [activeView, layout.canDockInspector, updateSettings]);

  const handleOpenDetails = useCallback(() => {
    if (activeView !== "sessions") return;
    if (layout.canDockInspector) {
      if (!settings.layout.inspector) {
        updateSettings((p) => ({
          ...p,
          layout: { ...p.layout, inspector: true },
        }));
      }
    } else {
      setPaletteOpen(false);
      setShortcutsOpen(false);
      setActiveOverlay("inspector");
    }
  }, [activeView, layout.canDockInspector, settings.layout.inspector, updateSettings]);

  const handleToggleTimeline = useCallback(() => {
    if (activeView !== "sessions") return;
    if (layout.timelineAutoCollapsed) {
      setTimelineTempOpen((v) => !v);
    } else {
      updateSettings((p) => ({ ...p, timeline: !p.timeline }));
    }
  }, [activeView, layout.timelineAutoCollapsed, updateSettings]);

  // Clean up all active timers on unmount
  useEffect(() => {
    return () => {
      if (toastTimer.current) window.clearTimeout(toastTimer.current);
      if (pulseTimer.current) window.clearTimeout(pulseTimer.current);
      if (saveTimer.current) window.clearTimeout(saveTimer.current);
      if (searchTimer.current) window.clearTimeout(searchTimer.current);
    };
  }, []);

  // Apply ui_scale to root font size (clamped to [0.75, 1.5] for display without mutating stored value)
  useEffect(() => {
    document.documentElement.style.fontSize = rootFontSizePercent(settings.ui_scale);
    return () => {
      document.documentElement.style.fontSize = "";
    };
  }, [settings.ui_scale]);

  // Load persisted settings & app version from Rust on startup
  useEffect(() => {
    if (!inTauri) return;
    let active = true;
    getAppVersion()
      .then((ver) => {
        if (active && ver) setAppVersion(ver);
      })
      .catch(() => {});

    getSettings()
      .then((loaded) => {
        if (!active) return;
        settingsDirtyRef.current = false;
        setSettings(loaded);
        setSearchInput(loaded.view.search);
        setSettingsLoaded(true);
      })
      .catch(() => {
        if (!active) return;
        // Keep settingsDirtyRef false so a load failure never overwrites settings.json with defaults.
        settingsDirtyRef.current = false;
        // Privacy-conservative fallback when the settings request itself fails (IPC error). An
        // unreadable or corrupt settings.json does not end up here: the backend answers with
        // defaults that already hide task labels (a missing file is a first start with labels on).
        // In memory only; nothing is persisted unless the user changes a setting.
        setSettings((p) => ({ ...p, show_task_labels: false }));
        setSettingsLoaded(true);
      });
    return () => {
      active = false;
    };
  }, [inTauri]);

  // Debounced settings persistence (only after user mutations!)
  useEffect(() => {
    if (!inTauri || !settingsLoaded || !settingsDirtyRef.current) return;
    if (saveTimer.current) window.clearTimeout(saveTimer.current);
    saveTimer.current = window.setTimeout(() => {
      void saveSettings(settings).catch(() => {});
    }, 300);
  }, [inTauri, settingsLoaded, settings]);

  // Fetch view payload with monotonic request sequence guard against out-of-order IPC responses
  const fetchPayload = useCallback(
    async (view: ViewState, force = false, opts?: { silent?: boolean; pulse?: boolean }) => {
      if (!inTauri) {
        setPayload(buildSyntheticPreviewPayload(previewScenario));
        setPayloadView(view);
        setLoadError(null);
        setLiveNowSec(Date.now() / 1000);
        return;
      }
      // F5, watcher events and focus refreshes must not collect with default settings.
      if (!settingsLoadedRef.current) return;
      const seq = ++requestSeqRef.current;
      const silent = opts?.silent ?? false;
      if (!silent) {
        inFlightVisibleRef.current += 1;
        setRefreshing(true);
      }
      try {
        const data = await queryView(view, force);
        if (seq !== requestSeqRef.current) return;
        setPayload(data);
        setPayloadView(view);
        setLoadError(null);
        setLiveNowSec(Math.max(Date.now() / 1000, data.collected_at));
        if (opts?.pulse) triggerLivePulse();
      } catch (err) {
        if (seq !== requestSeqRef.current) return;
        const msg = String(err);
        setLoadError(msg);
        if (!silent && payloadRef.current !== null) {
          showToast(`Collection error: ${sanitizeErrorMessage(msg)}`);
        }
      } finally {
        if (!silent) {
          inFlightVisibleRef.current = Math.max(0, inFlightVisibleRef.current - 1);
          if (inFlightVisibleRef.current === 0) setRefreshing(false);
        }
      }
    },
    [inTauri, showToast, triggerLivePulse, previewScenario],
  );

  useEffect(() => {
    if (!settingsLoaded) return;
    void fetchPayload(settings.view, false);
  }, [settingsLoaded, settings.view, fetchPayload]);

  // Subscribe to live Rust watcher push events (`sessions:updated`)
  const payloadRef = useRef<ViewPayload | null>(payload);
  payloadRef.current = payload;
  const viewRef = useRef(settings.view);
  viewRef.current = settings.view;
  useEffect(() => {
    if (!inTauri) return;
    let active = true;
    let unlisten: (() => void) | null = null;
    listenSessionsUpdated(() => {
      if (active && !livePausedRef.current) {
        void fetchPayload(viewRef.current, false, { silent: true, pulse: true });
      }
    })
      .then((fn) => {
        if (active) unlisten = fn;
        else fn();
      })
      .catch(() => {
        if (active) showToast("Live file-watcher subscription unavailable");
      });
    return () => {
      active = false;
      unlisten?.();
    };
  }, [inTauri, fetchPayload, showToast]);

  // Lightweight local clock ticker so snapshot age & active durations advance even while auto-refresh is paused (never queries IPC)
  const hasRunning = (payload?.running_count ?? 0) > 0;
  useEffect(() => {
    const intervalMs = !livePaused && hasRunning ? 5000 : 15000;
    const id = window.setInterval(() => {
      setLiveNowSec(Date.now() / 1000);
    }, intervalMs);
    return () => window.clearInterval(id);
  }, [livePaused, hasRunning]);

  // Silent catch-up refresh when desktop window regains focus (throttled with 2.5s cooldown)
  useEffect(() => {
    if (!inTauri) return;
    const onFocus = () => {
      if (livePausedRef.current) return;
      const nowMs = Date.now();
      if (nowMs - lastFocusRefreshRef.current < FOCUS_REFRESH_COOLDOWN_MS) return;
      lastFocusRefreshRef.current = nowMs;
      void fetchPayload(viewRef.current, true, { silent: true });
    };
    window.addEventListener("focus", onFocus);
    return () => window.removeEventListener("focus", onFocus);
  }, [inTauri, fetchPayload]);

  // StrictMode-safe toggle: perform IPC side effects outside React state updater
  const toggleLivePaused = useCallback(() => {
    const next = !livePausedRef.current;
    livePausedRef.current = next;
    setLivePausedState(next);
    if (inTauri) {
      void setLivePaused(next).catch(() => {});
      if (!next) {
        void fetchPayload(viewRef.current, true, { silent: true, pulse: true });
      }
    }
  }, [inTauri, fetchPayload]);

  const updateView = useCallback(
    (patch: Partial<ViewState>) => {
      if (patch.search !== undefined) {
        if (searchTimer.current) window.clearTimeout(searchTimer.current);
        setSearchInput(patch.search);
      }
      updateSettings((prev) => ({ ...prev, view: { ...prev.view, ...patch } }));
    },
    [updateSettings],
  );

  const handleSearchInputChange = useCallback(
    (val: string) => {
      setSearchInput(val);
      if (searchTimer.current) window.clearTimeout(searchTimer.current);
      if (val === "") {
        updateSettings((prev) => ({ ...prev, view: { ...prev.view, search: "" } }));
        return;
      }
      searchTimer.current = window.setTimeout(() => {
        updateSettings((prev) => ({ ...prev, view: { ...prev.view, search: val } }));
      }, SEARCH_DEBOUNCE_MS);
    },
    [updateSettings],
  );

  const resetFilters = useCallback(() => {
    updateView({ source: "all", project: null, model: null, channel: null, search: "" });
  }, [updateView]);

  const handleSortChange = useCallback(
    (col: SortColumn) => {
      updateSettings((prev) => {
        const [curCol, curDesc] = prev.sort;
        const nextDesc = curCol === col ? !curDesc : col !== "title" && col !== "model";
        return { ...prev, sort: [col, nextDesc] };
      });
    },
    [updateSettings],
  );

  const handleRefreshPrices = useCallback(async () => {
    if (!inTauri) {
      showToast("Price refresh runs in desktop app");
      return;
    }
    if (refreshingPricesRef.current) return;
    refreshingPricesRef.current = true;
    setRefreshingPrices(true);
    try {
      const status = await refreshPrices();
      showToast(`Loaded ${status.model_count} OpenRouter models`);
      await fetchPayload(viewRef.current, false);
    } catch (err) {
      showToast(`Price refresh failed: ${sanitizeErrorMessage(String(err))}`);
    } finally {
      refreshingPricesRef.current = false;
      setRefreshingPrices(false);
    }
  }, [inTauri, fetchPayload, showToast]);

  // Custom agent locations: the backend opens the native dialog, validates, stores,
  // reconciles the watches and rescans; afterwards the view is fetched again, also while live
  // updates are paused. The synthetic preview answers without a dialog: a synthetic rejection,
  // or (review scenario only) a synthetic success after a short wait; nothing is stored.
  const handleAddLocation = useCallback(
    async (adapterId: string, role: LocationRole): Promise<LocationChange> => {
      if (!inTauri) return syntheticPreviewAdd(previewScenario);
      const change = await pickAgentLocation(adapterId, role);
      if (change.status === "added") await fetchPayload(viewRef.current, false);
      return change;
    },
    [inTauri, fetchPayload, previewScenario],
  );

  const handleRemoveLocation = useCallback(
    async (adapterId: string, path: string): Promise<LocationChange> => {
      if (!inTauri) {
        return { status: "rejected", reason: "removing locations needs the desktop app" };
      }
      const change = await removeAgentLocation(adapterId, path);
      if (change.status === "removed") await fetchPayload(viewRef.current, false);
      return change;
    },
    [inTauri, fetchPayload],
  );

  const handleExport = useCallback(
    async (fmt: "csv" | "json") => {
      if (!inTauri) {
        showToast("Export requires desktop save dialog");
        return;
      }
      if (exportingRef.current) return; // a save dialog / export is already in flight
      if (!settingsLoaded) {
        showToast("Settings are still loading — try again in a moment");
        return;
      }
      exportingRef.current = true;
      const confirmedView = settings.view;
      const hadPendingSearch = searchInput.trim() !== confirmedView.search.trim();
      try {
        // Native save dialog + validated atomic write both happen in the Rust backend.
        const count = await exportView(confirmedView, fmt, settings.show_task_labels);
        if (count === null) return; // user cancelled the dialog — no success toast
        const unit = count === 1 ? "row" : "rows";
        const suffix = hadPendingSearch ? " (confirmed filters)" : "";
        showToast(`Exported ${count} ${unit} (${fmt.toUpperCase()})${suffix}`);
      } catch (err) {
        showToast(`Export failed: ${sanitizeErrorMessage(String(err))}`);
      } finally {
        exportingRef.current = false;
      }
    },
    [inTauri, settingsLoaded, settings.view, settings.show_task_labels, searchInput, showToast],
  );

  // Global keyboard shortcuts (respect modal isolation, view availability, and editable focus)
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const mod = e.ctrlKey || e.metaKey;
      const inEditable = isEditableElement(e.target);
      const modalBlocking = paletteOpen || shortcutsOpen || activeOverlay !== "none";

      if (e.key === "Escape") {
        if (paletteOpen) {
          e.preventDefault();
          setPaletteOpen(false);
        } else if (shortcutsOpen) {
          e.preventDefault();
          setShortcutsOpen(false);
        } else if (activeOverlay !== "none") {
          e.preventDefault();
          setActiveOverlay("none");
        } else if (!inEditable) {
          setSelectedIid(null);
        }
        return;
      }

      if (mod && e.key.toLowerCase() === "k") {
        e.preventDefault();
        if (paletteOpen) setPaletteOpen(false);
        else openPalette();
        return;
      }

      if (e.key === "F1") {
        e.preventDefault();
        if (shortcutsOpen) setShortcutsOpen(false);
        else openShortcuts();
        return;
      }

      // While any modal dialog or temporary drawer is open, block background workspace commands
      if (modalBlocking) return;

      if (mod && e.key.toLowerCase() === "f") {
        e.preventDefault();
        // Ctrl+F focuses local project search in Projects (except pure Unassigned view)
        if (activeView === "projects" && projectSearchInputRef.current) {
          projectSearchInputRef.current.focus();
          projectSearchInputRef.current.select();
        } else if (searchInputRef.current) {
          searchInputRef.current.focus();
          searchInputRef.current.select();
        } else {
          setSearchExpandSeq((n) => n + 1);
        }
      } else if (mod && e.key.toLowerCase() === "t") {
        if (activeView !== "sessions") return;
        e.preventDefault();
        handleToggleTimeline();
      } else if (mod && e.key.toLowerCase() === "i") {
        if (activeView !== "sessions") return;
        e.preventDefault();
        handleToggleInspector();
      } else if (mod && e.key.toLowerCase() === "b") {
        if (activeView === "sources") return;
        e.preventDefault();
        handleToggleSidebar();
      } else if (e.key === "F5") {
        e.preventDefault();
        void fetchPayload(viewRef.current, true);
      } else if (!inEditable && activeView === "sessions" && e.altKey && altSortDigit(e) !== null) {
        e.preventDefault();
        const col = SORT_COLS[(altSortDigit(e) ?? 1) - 1];
        if (col) handleSortChange(col);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [
    activeOverlay,
    activeView,
    fetchPayload,
    handleSortChange,
    handleToggleInspector,
    handleToggleSidebar,
    handleToggleTimeline,
    openPalette,
    openShortcuts,
    paletteOpen,
    shortcutsOpen,
  ]);

  const nodeIndex = useMemo(() => (payload ? indexNodes(payload.tree) : new Map()), [payload]);
  const selectedNode = selectedIid ? (nodeIndex.get(selectedIid) ?? null) : null;
  const missingSelectionNotice =
    selectedIid !== null && selectedNode === null && payload !== null
      ? "Previously selected session is outside the current filter or period."
      : null;

  const handleJumpToTarget = useCallback(
    (targetIid: string) => {
      if (nodeIndex.has(targetIid)) {
        const resolved = nodeIndex.get(targetIid)!;
        setSelectedIid(resolved.iid);
        setTreeJumpRequest({ iid: resolved.iid, seq: ++jumpSeqRef.current });
      } else {
        showToast("Target session is outside the active period or filter");
      }
    },
    [nodeIndex, showToast],
  );

  const sortTuple: [SortColumn, boolean] = [
    (SORT_COLS.includes(settings.sort[0] as SortColumn)
      ? settings.sort[0]
      : "latest") as SortColumn,
    settings.sort[1],
  ];

  const openSourcesSection = useCallback((section: "warnings" | "pricing") => {
    setActiveView("sources");
    setSourcesFocusSection({ section, seq: ++focusSeqRef.current });
  }, []);

  const displayedView = payloadView ?? settings.view;
  const isViewTransitioning =
    inTauri &&
    payload !== null &&
    payloadView !== null &&
    (payloadView.period !== settings.view.period ||
      payloadView.custom_hours !== settings.view.custom_hours ||
      payloadView.source !== settings.view.source ||
      payloadView.project !== settings.view.project ||
      payloadView.channel !== settings.view.channel ||
      payloadView.model !== settings.view.model ||
      payloadView.search !== settings.view.search ||
      payloadView.group_by !== settings.view.group_by);

  const emptyDecision = useMemo(
    () => resolveViewEmptyState({ payload, loadError, view: displayedView }),
    [payload, loadError, displayedView],
  );
  const suppressTimeline = shouldSuppressTimeline(emptyDecision);
  const isFirstRunEmpty =
    emptyDecision.kind === "no-stores" || emptyDecision.kind === "no-sessions";

  // Drawers live only inside the workspace branch. If that branch is not rendered (no payload,
  // Sources, first-run empty state), a stale overlay flag would block shortcuts invisibly.
  const workspaceRendered = payload !== null && activeView !== "sources" && !isFirstRunEmpty;
  useEffect(() => {
    if (!workspaceRendered && activeOverlay !== "none") setActiveOverlay("none");
  }, [workspaceRendered, activeOverlay]);

  const effectiveNowSec = payload ? Math.max(payload.collected_at, liveNowSec) : liveNowSec;

  return (
    <div ref={shellRef} className="flex h-full flex-col bg-[var(--bg-app)] text-[var(--text-1)]">
      {!inTauri && previewScenario !== "showcase" && (
        <div
          role="status"
          className="flex shrink-0 items-center justify-center gap-2 border-b border-[#4a3b14] bg-[#2a210d] px-3 py-1 text-[length:var(--font-meta)] text-[#e8bd4f] select-none"
        >
          <span className="font-semibold tracking-wider uppercase">Synthetic Preview Mode</span>
          <span className="text-[#c9a954]">
            — displaying synthetic sample data only; launch the Tauri desktop app to monitor local
            agent stores.
          </span>
        </div>
      )}

      <Topbar
        activeView={activeView}
        onChangeView={setActiveView}
        search={searchInput}
        onSearchChange={handleSearchInputChange}
        onCommitSourcesSearch={(q) => {
          updateView({ search: q });
          setActiveView("sessions");
        }}
        searchInputRef={searchInputRef}
        searchExpandSeq={searchExpandSeq}
        runningCount={payload?.running_count ?? 0}
        openCount={payload?.open_count ?? 0}
        onJumpLive={() => {
          setActiveView("sessions");
          updateView({ period: "live" });
        }}
        livePaused={livePaused}
        livePulse={livePulse}
        onToggleLivePaused={toggleLivePaused}
        onRefresh={() => void fetchPayload(settings.view, true)}
        refreshing={refreshing}
        onOpenCommandPalette={openPalette}
        onExportCsv={() => void handleExport("csv")}
        onExportJson={() => void handleExport("json")}
        compact={settings.compact}
        onToggleCompact={() => updateSettings((p) => ({ ...p, compact: !p.compact }))}
        sidebarVisible={layout.sidebarMode === "docked" || layout.sidebarMode === "overlay-open"}
        onToggleSidebar={handleToggleSidebar}
        inspectorVisible={
          layout.inspectorMode === "docked" || layout.inspectorMode === "overlay-open"
        }
        onToggleInspector={handleToggleInspector}
        timelineVisible={layout.timelineEffectiveOpen}
        onToggleTimeline={handleToggleTimeline}
        showTaskLabels={settings.show_task_labels}
        onToggleTaskLabels={() =>
          updateSettings((p) => ({ ...p, show_task_labels: !p.show_task_labels }))
        }
        onOpenShortcuts={openShortcuts}
        containerWidth={measuredSize.width}
        uiScale={layout.scale}
      />

      {!payload ? (
        emptyDecision.kind === "initial-error" ? (
          <div
            role="alert"
            className="flex flex-1 flex-col items-center justify-center gap-3 p-6 text-center"
          >
            <p className="text-[length:var(--font-heading)] font-medium text-[var(--text-1)]">
              {emptyDecision.title}
            </p>
            <p className="font-mono-num max-w-md text-[length:var(--font-table)] text-[var(--text-3)]">
              {emptyDecision.detail}
            </p>
            <button
              type="button"
              onClick={() => {
                setLoadError(null);
                void fetchPayload(settings.view, true);
              }}
              className="min-h-[30px] rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-3.5 py-1.5 text-[length:var(--font-table)] text-[var(--text-1)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-selected)]"
            >
              Retry scan
            </button>
          </div>
        ) : (
          <div className="flex flex-1 items-center justify-center text-[length:var(--font-table)] text-[var(--text-3)]">
            {emptyDecision.title}
          </div>
        )
      ) : activeView === "sources" ? (
        <div className="flex min-h-0 flex-1 flex-col">
          {emptyDecision.staleError && (
            <StaleSnapshotBanner
              error={emptyDecision.staleError}
              onRetry={() => void fetchPayload(settings.view, true)}
            />
          )}
        <SourcesView
          payload={payload}
          appVersion={appVersion}
          refreshingPrices={refreshingPrices}
          focusSection={sourcesFocusSection}
          onFocusHandled={() => setSourcesFocusSection(null)}
          onRefreshPrices={() => void handleRefreshPrices()}
          onAddLocation={handleAddLocation}
          onRemoveLocation={handleRemoveLocation}
          onCopyReport={async () => {
            try {
              await navigator.clipboard.writeText(payload.doctor_text);
              showToast("Diagnostics report copied");
            } catch {
              showToast("Clipboard unavailable");
            }
          }}
        />
        </div>
      ) : isFirstRunEmpty ? (
        <div className="flex min-h-0 flex-1 flex-col">
          {emptyDecision.staleError && (
            <StaleSnapshotBanner
              error={emptyDecision.staleError}
              onRetry={() => void fetchPayload(settings.view, true)}
            />
          )}
          <EmptyStatePanel
            decision={emptyDecision}
            onCheckSources={() =>
              payload.warnings.length > 0
                ? openSourcesSection("warnings")
                : setActiveView("sources")
            }
            onScanAgain={() => void fetchPayload(settings.view, true)}
          />
        </div>
      ) : (
        <div className="flex min-h-0 flex-1 flex-col">
          {emptyDecision.staleError && (
            <StaleSnapshotBanner
              error={emptyDecision.staleError}
              onRetry={() => void fetchPayload(settings.view, true)}
            />
          )}
          {isViewTransitioning && (
            <div
              role="status"
              className="flex shrink-0 items-center gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-raised)] px-3 py-1 text-[length:var(--font-meta)] text-[var(--text-3)]"
            >
              <span>Updating view…</span>
            </div>
          )}
          <div className="flex min-h-0 flex-1">
            {layout.sidebarMode === "docked" && (
              <div ref={dockedSidebarWrapRef} className="flex min-h-0 shrink-0">
                <Sidebar
                  view={settings.view}
                  facets={payload.facets}
                  sourceColors={payload.source_colors}
                  onUpdateView={updateView}
                  onOpenProjectsView={() => setActiveView("projects")}
                  showAllProjectsLink={activeView !== "projects"}
                  widthPx={layout.sidebarWidth}
                />
              </div>
            )}

            {activeView === "sessions" ? (
              <>
                <main className="flex min-h-0 min-w-0 flex-1 flex-col">
                  <SummaryRow
                    filteredCount={payload.filtered_count}
                    filteredSubagents={payload.filtered_subagents}
                    breakdown={payload.breakdown}
                    costSummary={payload.cost_summary}
                    estimatedCostUsd={payload.estimated_cost_usd}
                    hourlyTokens={payload.hourly_tokens}
                    bucketCoverage={payload.bucket_coverage}
                    anyRunning={payload.running_count > 0}
                    showSparkline={layout.showSummarySparkline}
                  />

                  <SessionTree
                    tree={payload.tree}
                    nowSec={effectiveNowSec}
                    view={settings.view}
                    emptyDecision={emptyDecision}
                    activeView={activeView}
                    periodCounts={payload.facets.period}
                    customPeriodRequestSeq={customPeriodRequestSeq}
                    filteredCount={payload.filtered_count}
                    filteredSubagents={payload.filtered_subagents}
                    outsidePeriodHits={payload.outside_period_hits}
                    sourceColors={payload.source_colors}
                    selectedIid={selectedIid}
                    onSelect={setSelectedIid}
                    jumpRequest={treeJumpRequest}
                    onJumpHandled={() => setTreeJumpRequest(null)}
                    openMap={treeOpenMap}
                    onOpenMapChange={setTreeOpenMap}
                    expandedLimits={treeExpandedLimits}
                    onExpandedLimitsChange={setTreeExpandedLimits}
                    sort={sortTuple}
                    onSortChange={handleSortChange}
                    compact={settings.compact}
                    uiScale={layout.scale}
                    mainWidth={layout.mainWidth}
                    showTaskLabels={settings.show_task_labels}
                    sidebarOpen={layout.sidebarMode === "docked"}
                    onToggleSidebar={handleToggleSidebar}
                    filtersTriggerRef={filtersTriggerRef}
                    inspectorVisible={layout.inspectorMode === "docked"}
                    onOpenDetails={handleOpenDetails}
                    detailsTriggerRef={detailsTriggerRef}
                    onUpdateView={updateView}
                    onResetFilters={resetFilters}
                  />

                  {!suppressTimeline && (
                    <Timeline
                      tree={payload.tree}
                      nowSec={effectiveNowSec}
                      windowSecs={settings.timeline_window}
                      open={layout.timelineEffectiveOpen}
                      maxBodyHeight={layout.timelineMaxBodyHeight}
                      mainWidth={layout.mainWidth}
                      uiScale={layout.scale}
                      showTaskLabels={settings.show_task_labels}
                      onToggleOpen={handleToggleTimeline}
                      onWindowChange={(secs) =>
                        updateSettings((p) => ({ ...p, timeline_window: secs }))
                      }
                      selectedIid={selectedIid}
                      onSelect={handleJumpToTarget}
                      sourceColors={payload.source_colors}
                    />
                  )}
                </main>

                {layout.inspectorMode === "docked" && (
                  <div ref={dockedInspectorWrapRef} className="flex min-h-0 shrink-0">
                    <Inspector
                      node={selectedNode}
                      missingSelectionNotice={missingSelectionNotice}
                      onDismissMissingSelection={() => setSelectedIid(null)}
                      payload={payload}
                      nowSec={effectiveNowSec}
                      widthPx={layout.inspectorWidth}
                      showTaskLabels={settings.show_task_labels}
                      onClose={handleToggleInspector}
                      onSelectIid={handleJumpToTarget}
                      onNotify={showToast}
                    />
                  </div>
                )}
              </>
            ) : activeView === "projects" ? (
              <ProjectsView
                payload={payload}
                nowSec={effectiveNowSec}
                view={settings.view}
                displayedView={displayedView}
                emptyDecision={emptyDecision}
                activeView={activeView}
                customPeriodRequestSeq={customPeriodRequestSeq}
                sidebarOpen={layout.sidebarMode === "docked"}
                onToggleSidebar={handleToggleSidebar}
                filtersTriggerRef={filtersTriggerRef}
                projectSearchInputRef={projectSearchInputRef}
                onUpdateView={updateView}
                onResetFilters={resetFilters}
                onOpenProject={(projName) => {
                  updateView({ project: projName });
                  setActiveView("sessions");
                }}
              />
            ) : (
              <AnalyticsView
                payload={payload}
                view={settings.view}
                displayedView={displayedView}
                emptyDecision={emptyDecision}
                activeView={activeView}
                customPeriodRequestSeq={customPeriodRequestSeq}
                sidebarOpen={layout.sidebarMode === "docked"}
                onToggleSidebar={handleToggleSidebar}
                filtersTriggerRef={filtersTriggerRef}
                onUpdateView={updateView}
                onResetFilters={resetFilters}
                onOpenPricing={() => openSourcesSection("pricing")}
                onFilterSource={(src) =>
                  updateView({ source: settings.view.source === src ? "all" : src })
                }
                onFilterProject={(proj) =>
                  updateView({ project: settings.view.project === proj ? null : proj })
                }
                onFilterModel={(model) =>
                  updateView({ model: settings.view.model === model ? null : model })
                }
              />
            )}

            {/* Temporary modal side panels when window width cannot dock them */}
            <DrawerPanel
              open={layout.sidebarMode === "overlay-open"}
              side="left"
              widthPx={Math.max(240, layout.sidebarWidth)}
              label="Filters"
              onClose={() => setActiveOverlay("none")}
              fallbackFocusRef={filtersTriggerRef}
            >
              <Sidebar
                view={settings.view}
                facets={payload.facets}
                sourceColors={payload.source_colors}
                onUpdateView={updateView}
                onOpenProjectsView={() => {
                  setActiveOverlay("none");
                  setActiveView("projects");
                }}
                showAllProjectsLink={activeView !== "projects"}
                inDrawer
                onCloseDrawer={() => setActiveOverlay("none")}
              />
            </DrawerPanel>

            <DrawerPanel
              open={layout.inspectorMode === "overlay-open"}
              side="right"
              widthPx={layout.inspectorWidth}
              label={selectedNode ? "Session details" : "View summary"}
              onClose={() => setActiveOverlay("none")}
              fallbackFocusRef={detailsTriggerRef}
            >
              <Inspector
                node={selectedNode}
                missingSelectionNotice={missingSelectionNotice}
                onDismissMissingSelection={() => setSelectedIid(null)}
                payload={payload}
                nowSec={effectiveNowSec}
                inDrawer
                showTaskLabels={settings.show_task_labels}
                onClose={() => setActiveOverlay("none")}
                onSelectIid={handleJumpToTarget}
                onNotify={showToast}
              />
            </DrawerPanel>
          </div>
        </div>
      )}

      {/* Dedicated visible live region for notifications (never truncated inside StatusBar) */}
      <div
        role="status"
        aria-live="polite"
        aria-atomic="true"
        className="pointer-events-none fixed bottom-9 right-4 z-50 max-w-sm"
      >
        {toast && (
          <div className="pointer-events-auto rounded-[var(--radius-md)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-3 py-1.5 text-[length:var(--font-meta)] font-medium text-[var(--text-1)] shadow-xl">
            {toast}
          </div>
        )}
      </div>

      {payload && (
        <StatusBar
          collectedAt={payload.collected_at}
          nowSec={effectiveNowSec}
          durationMs={payload.total_duration_ms}
          livePaused={livePaused}
          pricingStatus={payload.pricing_status}
          warningCount={payload.warnings.length}
          sourceIssueCount={totalSourceIssues(payload.source_health)}
          syntheticMode={!inTauri}
          showScanTime={measuredSize.width >= Math.round(1020 * layout.scale)}
          onOpenPricing={() => openSourcesSection("pricing")}
          onOpenWarnings={() => openSourcesSection("warnings")}
          onOpenSourceIssues={() => openSourcesSection("warnings")}
        />
      )}

      <CommandPalette
        open={paletteOpen}
        onClose={() => setPaletteOpen(false)}
        activeView={activeView}
        payload={payload}
        showTaskLabels={settings.show_task_labels}
        onChangeView={setActiveView}
        onUpdateView={updateView}
        onRequestCustomPeriod={() => setCustomPeriodRequestSeq((n) => n + 1)}
        onRefresh={() => void fetchPayload(settings.view, true)}
        onRefreshPrices={() => openSourcesSection("pricing")}
        onToggleSidebar={handleToggleSidebar}
        onToggleTimeline={handleToggleTimeline}
        onToggleInspector={handleToggleInspector}
        onToggleTaskLabels={() =>
          updateSettings((p) => ({ ...p, show_task_labels: !p.show_task_labels }))
        }
        onExportCsv={() => void handleExport("csv")}
        onExportJson={() => void handleExport("json")}
      />

      <ShortcutsModal open={shortcutsOpen} onClose={() => setShortcutsOpen(false)} />
    </div>
  );
}
