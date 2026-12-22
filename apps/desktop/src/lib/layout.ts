import { effectiveUiScale } from "./scale";
import type { MainView } from "./types";

export const SIDEBAR_BASE_WIDTH_PX = 212;
export const DEFAULT_INSPECTOR_WIDTH_PX = 368;
export const MIN_INSPECTOR_WIDTH_PX = 300;
export const MAX_INSPECTOR_WIDTH_PX = 480;
export const MIN_MAIN_DOCKED_WIDTH_PX = 720;
export const MIN_TIMELINE_AUTO_OPEN_HEIGHT_PX = 640;

export type PanelSlotMode = "docked" | "overlay-closed" | "overlay-open" | "hidden";
export type ActiveOverlay = "none" | "filters" | "inspector";
export type SessionColumnTier = "core" | "with-model" | "full";
export type SessionColumnId = "title" | "model" | "latest" | "duration" | "sub" | "tokens" | "context";

export interface LayoutPreferences {
  sidebar: boolean;
  inspector: boolean;
  inspectorWidth: number | null | undefined;
  timeline: boolean;
  timelineHeight: number | null | undefined;
}

export interface WorkspaceLayoutInput {
  activeView: MainView;
  containerWidth: number;
  containerHeight: number;
  uiScale: number;
  prefs: LayoutPreferences;
  activeOverlay: ActiveOverlay;
  /** Temporary user override for timeline when auto-collapsed due to tight height. */
  timelineTempOpen?: boolean;
}

export interface WorkspaceLayout {
  scale: number;
  sidebarWidth: number;
  inspectorWidth: number;
  sidebarMode: PanelSlotMode;
  inspectorMode: PanelSlotMode;
  /** True when the container can dock the sidebar (if desired). */
  canDockSidebar: boolean;
  /** True when the container can dock the inspector (given sidebar docking state). */
  canDockInspector: boolean;
  /** Usable inner width of the main content area (table / projects / analytics / sources). */
  mainWidth: number;
  /** True when tight vertical height auto-collapses the timeline unless temporarily expanded. */
  timelineAutoCollapsed: boolean;
  /** Effective open state of the timeline body. */
  timelineEffectiveOpen: boolean;
  /** Maximum pixel height for the open timeline body so >= 6 table rows stay visible. */
  timelineMaxBodyHeight: number;
  /** Container-derived grid column count for summary / card strips (replaces viewport lg:). */
  cardColumns: 1 | 2 | 3 | 4;
  /** True when SummaryRow has enough width for the 24h hourly sparkline. */
  showSummarySparkline: boolean;
}

export interface SessionColumnSpec {
  id: SessionColumnId;
  label: string;
  align: "left" | "right";
  widthCss: string;
  minPx: number;
}

export interface SessionColumnLayout {
  tier: SessionColumnTier;
  columns: SessionColumnSpec[];
  hiddenColumns: SessionColumnId[];
  gridTemplateColumns: string;
}

/**
 * Clamp stored inspector width for rendering only without mutating settings.
 * Handles 368 (frontend default), 380 (Rust default), 390 (IPC test), or extreme/invalid values.
 */
export function normalizeInspectorWidth(
  raw: number | null | undefined,
  scale: number,
  containerWidth: number,
): number {
  const s = effectiveUiScale(scale);
  const base =
    raw !== null && raw !== undefined && Number.isFinite(raw) && raw > 0
      ? Math.min(MAX_INSPECTOR_WIDTH_PX, Math.max(MIN_INSPECTOR_WIDTH_PX, raw))
      : DEFAULT_INSPECTOR_WIDTH_PX;
  const scaled = Math.round(base * s);
  const maxForViewport = Math.max(Math.round(MIN_INSPECTOR_WIDTH_PX * Math.min(s, 1.15)), Math.floor(containerWidth * 0.42));
  return Math.min(scaled, maxForViewport);
}

/**
 * Pure container-based workspace layout computation.
 * Never mutates user preferences; separates persisted desires from current presentation.
 */
export function computeWorkspaceLayout(input: WorkspaceLayoutInput): WorkspaceLayout {
  const scale = effectiveUiScale(input.uiScale);
  const width = Math.max(320, Math.round(input.containerWidth));
  const height = Math.max(320, Math.round(input.containerHeight));
  const { activeView, prefs, activeOverlay } = input;

  const hasFiltersInView = activeView !== "sources";
  const hasInspectorInView = activeView === "sessions";

  const sidebarWidth = Math.round(SIDEBAR_BASE_WIDTH_PX * scale);
  const inspectorWidth = normalizeInspectorWidth(prefs.inspectorWidth, scale, width);
  const minMain = Math.round(MIN_MAIN_DOCKED_WIDTH_PX * scale);

  // Reserve list/content width first. Dock sidebar if it fits alongside the minimum main area.
  const canDockSidebar = hasFiltersInView && width >= minMain + sidebarWidth;
  const sidebarDocked = canDockSidebar && prefs.sidebar;

  // Dock inspector only in Sessions if it fits alongside minimum main area (+ docked sidebar if present).
  const usedBySidebar = sidebarDocked ? sidebarWidth : 0;
  const canDockInspector = hasInspectorInView && width >= usedBySidebar + minMain + inspectorWidth;
  const inspectorDocked = canDockInspector && prefs.inspector;

  let sidebarMode: PanelSlotMode = "hidden";
  if (hasFiltersInView) {
    if (sidebarDocked) {
      sidebarMode = "docked";
    } else if (!canDockSidebar) {
      sidebarMode = activeOverlay === "filters" ? "overlay-open" : "overlay-closed";
    } else {
      // Wide enough to dock, but manually hidden by user preference
      sidebarMode = "hidden";
    }
  }

  let inspectorMode: PanelSlotMode = "hidden";
  if (hasInspectorInView) {
    if (inspectorDocked) {
      inspectorMode = "docked";
    } else if (!canDockInspector) {
      inspectorMode = activeOverlay === "inspector" ? "overlay-open" : "overlay-closed";
    } else {
      // Wide enough to dock, but manually hidden by user preference
      inspectorMode = "hidden";
    }
  }

  const mainWidth = Math.max(
    320,
    width - (sidebarDocked ? sidebarWidth : 0) - (inspectorDocked ? inspectorWidth : 0),
  );

  // Timeline height budget: keep >= 6 full session rows at 900x580
  const minAutoHeight = Math.round(MIN_TIMELINE_AUTO_OPEN_HEIGHT_PX * Math.min(scale, 1.2));
  const timelineAutoCollapsed = height < minAutoHeight;
  const timelineEffectiveOpen = timelineAutoCollapsed
    ? Boolean(input.timelineTempOpen)
    : prefs.timeline;

  const desiredTimeline =
    prefs.timelineHeight !== null &&
    prefs.timelineHeight !== undefined &&
    Number.isFinite(prefs.timelineHeight) &&
    prefs.timelineHeight >= 96
      ? Math.min(360, Math.round(prefs.timelineHeight))
      : 196;

  // Reserve space for SummaryRow + Toolbar + TableHeader + >=5 rows + Timeline header (~360px @ 100%)
  const reservedForTableAndChrome = Math.round(372 * scale);
  const availableTimeline = Math.max(96, height - reservedForTableAndChrome);
  const timelineMaxBodyHeight = Math.min(desiredTimeline, availableTimeline);

  const cardColumns: 1 | 2 | 3 | 4 =
    mainWidth >= Math.round(860 * scale)
      ? 4
      : mainWidth >= Math.round(640 * scale)
        ? 3
        : mainWidth >= Math.round(420 * scale)
          ? 2
          : 1;

  const showSummarySparkline = mainWidth >= Math.round(680 * scale);

  return {
    scale,
    sidebarWidth,
    inspectorWidth,
    sidebarMode,
    inspectorMode,
    canDockSidebar,
    canDockInspector,
    mainWidth,
    timelineAutoCollapsed,
    timelineEffectiveOpen,
    timelineMaxBodyHeight,
    cardColumns,
    showSummarySparkline,
  };
}

/**
 * Shared column definition for BOTH SessionTree header and virtualized rows.
 * Drop order when space tightens: first Duration + Sub, then Model.
 * Session, Last, Tokens, and Context are ALWAYS visible without horizontal scrolling.
 */
export function computeSessionColumns(mainWidth: number, uiScale: number): SessionColumnLayout {
  const s = effectiveUiScale(uiScale);
  const px = (n: number) => Math.round(n * s);

  const titleCol: SessionColumnSpec = {
    id: "title",
    label: "Session",
    align: "left",
    widthCss: `minmax(${px(180)}px, 1fr)`,
    minPx: px(180),
  };
  const modelCol: SessionColumnSpec = {
    id: "model",
    label: "Model",
    align: "left",
    widthCss: `${px(152)}px`,
    minPx: px(152),
  };
  const latestCol: SessionColumnSpec = {
    id: "latest",
    label: "Last",
    align: "right",
    widthCss: `${px(58)}px`,
    minPx: px(58),
  };
  const durationCol: SessionColumnSpec = {
    id: "duration",
    label: "Duration",
    align: "right",
    widthCss: `${px(72)}px`,
    minPx: px(72),
  };
  const subCol: SessionColumnSpec = {
    id: "sub",
    label: "Sub",
    align: "right",
    widthCss: `${px(44)}px`,
    minPx: px(44),
  };
  const tokensCol: SessionColumnSpec = {
    id: "tokens",
    label: "Tokens",
    align: "right",
    widthCss: `${px(78)}px`,
    minPx: px(78),
  };
  const contextCol: SessionColumnSpec = {
    id: "context",
    label: "Context",
    align: "right",
    widthCss: `${px(88)}px`,
    minPx: px(88),
  };

  // Account for padding + vertical scrollbar (~32px)
  const usable = Math.max(0, mainWidth - 32);
  const fullMin =
    titleCol.minPx +
    modelCol.minPx +
    latestCol.minPx +
    durationCol.minPx +
    subCol.minPx +
    tokensCol.minPx +
    contextCol.minPx;
  const withModelMin =
    titleCol.minPx + modelCol.minPx + latestCol.minPx + tokensCol.minPx + contextCol.minPx;

  let tier: SessionColumnTier;
  let columns: SessionColumnSpec[];
  let hiddenColumns: SessionColumnId[];

  if (usable >= fullMin) {
    tier = "full";
    columns = [titleCol, modelCol, latestCol, durationCol, subCol, tokensCol, contextCol];
    hiddenColumns = [];
  } else if (usable >= withModelMin) {
    tier = "with-model";
    columns = [titleCol, modelCol, latestCol, tokensCol, contextCol];
    hiddenColumns = ["duration", "sub"];
  } else {
    tier = "core";
    columns = [titleCol, latestCol, tokensCol, contextCol];
    hiddenColumns = ["model", "duration", "sub"];
  }

  return {
    tier,
    columns,
    hiddenColumns,
    gridTemplateColumns: columns.map((c) => c.widthCss).join(" "),
  };
}
