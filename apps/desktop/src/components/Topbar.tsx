import {
  Check,
  ChevronDown,
  Download,
  HelpCircle,
  MoreHorizontal,
  RefreshCw,
  Search,
  SlidersHorizontal,
  X,
} from "lucide-react";
import { type RefObject, useEffect, useLayoutEffect, useRef, useState } from "react";
import { formatModShortcut, isMacPlatform } from "../lib/actions";
import type { MainView } from "../lib/types";

export const TASK_LABELS_PRIVACY_HINT =
  "Hides task labels in the UI and export values. Search may still match them. Session titles remain visible.";

interface TopbarProps {
  activeView: MainView;
  onChangeView: (v: MainView) => void;
  search: string;
  onSearchChange: (val: string) => void;
  /** When in Sources view, search stays a local draft until confirmed (Enter / button) -> switches to Sessions. */
  onCommitSourcesSearch?: (val: string) => void;
  searchInputRef: RefObject<HTMLInputElement | null>;
  /** Incrementing token (e.g. Ctrl+F) to expand collapsed search and focus it after mount. */
  searchExpandSeq?: number;
  runningCount: number;
  openCount: number;
  onJumpLive: () => void;
  livePaused: boolean;
  livePulse: boolean;
  onToggleLivePaused: () => void;
  onRefresh: () => void;
  refreshing: boolean;
  onOpenCommandPalette: () => void;
  onExportCsv: () => void;
  onExportJson: () => void;
  compact: boolean;
  onToggleCompact: () => void;
  sidebarVisible?: boolean;
  onToggleSidebar?: () => void;
  inspectorVisible?: boolean;
  onToggleInspector?: () => void;
  timelineVisible?: boolean;
  onToggleTimeline?: () => void;
  showTaskLabels?: boolean;
  onToggleTaskLabels?: () => void;
  onOpenShortcuts: () => void;
  containerWidth?: number;
  uiScale?: number;
}

type OpenMenu = "none" | "view" | "export" | "more";

function focusMenuItems(menuEl: HTMLElement | null): HTMLElement[] {
  if (!menuEl) return [];
  return Array.from(menuEl.querySelectorAll<HTMLElement>('[role="menuitem"], [role="menuitemcheckbox"]'));
}

export function Topbar({
  activeView,
  onChangeView,
  search,
  onSearchChange,
  onCommitSourcesSearch,
  searchInputRef,
  searchExpandSeq = 0,
  runningCount,
  openCount,
  onJumpLive,
  livePaused,
  livePulse,
  onToggleLivePaused,
  onRefresh,
  refreshing,
  onOpenCommandPalette,
  onExportCsv,
  onExportJson,
  compact,
  onToggleCompact,
  sidebarVisible = true,
  onToggleSidebar,
  inspectorVisible = true,
  onToggleInspector,
  timelineVisible = true,
  onToggleTimeline,
  showTaskLabels = true,
  onToggleTaskLabels,
  onOpenShortcuts,
  containerWidth = 1480,
  uiScale = 1.0,
}: TopbarProps) {
  const isMac = isMacPlatform();
  const anyRunning = runningCount > 0;
  const anyOpen = openCount > 0;
  const isHot = anyRunning || anyOpen;

  const narrowSearch = containerWidth < Math.round(1120 * uiScale);
  const collapseActionsToMore = containerWidth < Math.round(1260 * uiScale);
  const compactCounts = containerWidth < Math.round(1040 * uiScale);
  // Smallest tier (e.g. 900 px at 150 %): icon-only secondary labels so navigation, search,
  // status, auto-refresh and More always stay reachable instead of overflowing the window.
  const minimalTopbar = containerWidth < Math.round(820 * uiScale);

  const [openMenu, setOpenMenu] = useState<OpenMenu>("none");
  const [searchExpanded, setSearchExpanded] = useState(false);
  const [sourcesDraft, setSourcesDraft] = useState(search);
  const isSourcesDraftMode = activeView === "sources" && Boolean(onCommitSourcesSearch);

  useEffect(() => {
    if (activeView === "sources") {
      setSourcesDraft(search);
    }
  }, [activeView, search]);

  const effectiveSearchValue = isSourcesDraftMode ? sourcesDraft : search;
  const handleEffectiveSearchChange = (val: string) => {
    if (isSourcesDraftMode) setSourcesDraft(val);
    else onSearchChange(val);
  };
  const commitSourcesDraft = () => {
    if (!isSourcesDraftMode || !onCommitSourcesSearch) return;
    setSearchExpanded(false);
    onCommitSourcesSearch(sourcesDraft);
  };

  const menuContainerRef = useRef<HTMLDivElement>(null);
  const menuListRef = useRef<HTMLDivElement>(null);
  const viewTriggerRef = useRef<HTMLButtonElement>(null);
  const exportTriggerRef = useRef<HTMLButtonElement>(null);
  const moreTriggerRef = useRef<HTMLButtonElement>(null);
  const searchTriggerRef = useRef<HTMLButtonElement>(null);
  const searchPopoverRef = useRef<HTMLDivElement>(null);
  const lastSearchSeqRef = useRef(searchExpandSeq);

  // Close open menus on resize so detached popovers never clip
  useEffect(() => {
    setOpenMenu("none");
  }, [containerWidth, activeView]);

  // Expand collapsed search on explicit Ctrl+F request
  useEffect(() => {
    if (searchExpandSeq > lastSearchSeqRef.current) {
      lastSearchSeqRef.current = searchExpandSeq;
      if (narrowSearch) {
        setOpenMenu("none");
        setSearchExpanded(true);
      }
    }
  }, [searchExpandSeq, narrowSearch]);

  // Focus mounted collapsed search input right after render
  useLayoutEffect(() => {
    if (narrowSearch && searchExpanded) {
      searchInputRef.current?.focus();
      searchInputRef.current?.select();
    }
  }, [narrowSearch, searchExpanded, searchInputRef]);

  // Collapse inline search popover when switching back to wide mode
  useEffect(() => {
    if (!narrowSearch && searchExpanded) {
      setSearchExpanded(false);
    }
  }, [narrowSearch, searchExpanded]);

  // Outside click & Escape for menus
  useEffect(() => {
    if (openMenu === "none") return;
    const onPointerDown = (e: MouseEvent) => {
      if (menuContainerRef.current && !menuContainerRef.current.contains(e.target as Node)) {
        setOpenMenu("none");
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      // Only the top-most layer handles Escape: ignore it when focus is outside this menu
      // (e.g. in a palette or dialog opened on top).
      if (
        e.key === "Escape" &&
        menuContainerRef.current &&
        menuContainerRef.current.contains(e.target as Node)
      ) {
        e.preventDefault();
        e.stopPropagation();
        const prev = openMenu;
        setOpenMenu("none");
        if (prev === "view") viewTriggerRef.current?.focus();
        else if (prev === "export") exportTriggerRef.current?.focus();
        else if (prev === "more") moreTriggerRef.current?.focus();
      }
    };
    // A menu never stays open behind another surface that took focus.
    const onFocusIn = (e: FocusEvent) => {
      if (menuContainerRef.current && !menuContainerRef.current.contains(e.target as Node)) {
        setOpenMenu("none");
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
  }, [openMenu]);

  // Focus first item when a menu opens
  useLayoutEffect(() => {
    if (openMenu !== "none") {
      const items = focusMenuItems(menuListRef.current);
      items[0]?.focus();
    }
  }, [openMenu]);

  // Outside click for expanded narrow search
  useEffect(() => {
    if (!searchExpanded) return;
    const onPointerDown = (e: MouseEvent) => {
      if (searchPopoverRef.current && !searchPopoverRef.current.contains(e.target as Node)) {
        setSearchExpanded(false);
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    return () => document.removeEventListener("mousedown", onPointerDown);
  }, [searchExpanded]);

  const handleMenuKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    const items = focusMenuItems(menuListRef.current);
    if (items.length === 0) return;
    const cur = items.indexOf(document.activeElement as HTMLElement);
    if (e.key === "ArrowDown") {
      e.preventDefault();
      items[(cur + 1 + items.length) % items.length]?.focus();
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      items[(cur - 1 + items.length) % items.length]?.focus();
    } else if (e.key === "Home") {
      e.preventDefault();
      items[0]?.focus();
    } else if (e.key === "End") {
      e.preventDefault();
      items[items.length - 1]?.focus();
    }
  };

  const canToggleFilters = activeView !== "sources" && Boolean(onToggleSidebar);
  const canToggleSessionsPanels = activeView === "sessions";

  const renderViewCheckItems = () => (
    <>
      <MenuCheckItem
        label="Compact density"
        checked={compact}
        onClick={() => {
          onToggleCompact();
          setOpenMenu("none");
        }}
      />
      {canToggleFilters && onToggleSidebar && (
        <MenuCheckItem
          label="Show Filters"
          checked={sidebarVisible}
          shortcut={formatModShortcut("B", isMac)}
          onClick={() => {
            onToggleSidebar();
            setOpenMenu("none");
          }}
        />
      )}
      {canToggleSessionsPanels && onToggleInspector && (
        <MenuCheckItem
          label="Show Inspector"
          checked={inspectorVisible}
          shortcut={formatModShortcut("I", isMac)}
          onClick={() => {
            onToggleInspector();
            setOpenMenu("none");
          }}
        />
      )}
      {canToggleSessionsPanels && onToggleTimeline && (
        <MenuCheckItem
          label="Show Timeline"
          checked={timelineVisible}
          shortcut={formatModShortcut("T", isMac)}
          onClick={() => {
            onToggleTimeline();
            setOpenMenu("none");
          }}
        />
      )}
      {onToggleTaskLabels && (
        <>
          <div className="my-1 border-t border-[var(--border-subtle)]" />
          <MenuCheckItem
            label="Show task labels"
            checked={showTaskLabels}
            description={TASK_LABELS_PRIVACY_HINT}
            onClick={() => {
              onToggleTaskLabels();
              setOpenMenu("none");
            }}
          />
        </>
      )}
    </>
  );

  const runningSummaryAria = `Global: ${runningCount} running, ${openCount} open sessions — jump to Running & open`;

  return (
    <header className="relative flex min-h-[2.75rem] shrink-0 items-center gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-panel)] px-3 select-none">
      {/* Brand (never wraps mid-name) */}
      <div className="flex shrink-0 items-center gap-2 pr-1">
        <span
          aria-hidden="true"
          className={`inline-block h-2.5 w-2.5 shrink-0 rounded-full border ${
            anyRunning
              ? "border-[var(--state-running)] bg-[var(--state-running)] shadow-[0_0_8px_rgba(95,212,182,0.5)]"
              : "border-[var(--text-3)] bg-transparent"
          }`}
        />
        <span
          className={
            minimalTopbar
              ? "sr-only"
              : "whitespace-nowrap text-[length:var(--font-heading)] font-semibold tracking-tight text-[var(--text-1)]"
          }
        >
          ConvoyLens
        </span>
      </div>

      {/* Navigation Tabs */}
      <nav className="flex shrink-0 items-center gap-0.5" aria-label="Main views">
        {(
          [
            ["sessions", "Sessions"],
            ["projects", "Projects"],
            ["analytics", "Analytics"],
            ["sources", "Sources"],
          ] as [MainView, string][]
        ).map(([key, label]) => {
          const active = activeView === key;
          return (
            <button
              key={key}
              type="button"
              aria-current={active ? "page" : undefined}
              onClick={() => onChangeView(key)}
              className={`relative min-h-[28px] whitespace-nowrap rounded-[var(--radius-sm)] ${minimalTopbar ? "px-1.5" : "px-2.5"} py-1 text-[length:var(--font-table)] font-medium transition-colors ${
                active
                  ? "bg-[var(--bg-raised)] text-[var(--text-1)]"
                  : "text-[var(--text-3)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
              }`}
            >
              {label}
              {active && (
                <span className="absolute inset-x-2 -bottom-[8px] h-[2px] rounded-full bg-[var(--text-1)]" />
              )}
            </button>
          );
        })}
      </nav>

      {/* Search (inline field on wide screens; labeled expandable action on narrow screens) */}
      {!narrowSearch ? (
        <div className="relative mx-1 flex min-w-[11.25rem] max-w-md flex-1 items-center gap-1">
          <div className="relative flex flex-1 items-center">
            <Search
              className="pointer-events-none absolute left-2.5 h-3.5 w-3.5 text-[var(--text-3)]"
              aria-hidden="true"
            />
            <input
              ref={searchInputRef}
              type="text"
              aria-label="Search sessions"
              value={effectiveSearchValue}
              onChange={(e) => handleEffectiveSearchChange(e.target.value)}
              onKeyDown={(e) => {
                if (isSourcesDraftMode) {
                  if (e.key === "Enter") {
                    e.preventDefault();
                    commitSourcesDraft();
                  } else if (e.key === "Escape") {
                    e.preventDefault();
                    e.stopPropagation();
                    setSourcesDraft(search);
                    searchInputRef.current?.blur();
                  }
                }
              }}
              placeholder={
                isSourcesDraftMode
                  ? "Search sessions (Enter to open Sessions)…"
                  : "Search title, model, project, agent, ID…"
              }
              className="h-7 w-full rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-app)] text-ellipsis pl-8 pr-16 text-[length:var(--font-meta)] text-[var(--text-1)] placeholder-[var(--text-3)]"
            />
            {effectiveSearchValue ? (
              <button
                type="button"
                onClick={() => handleEffectiveSearchChange("")}
                aria-label="Clear search"
                className="absolute right-1 flex h-6 w-6 items-center justify-center rounded text-[var(--text-3)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
              >
                <X className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            ) : (
              <span
                aria-hidden="true"
                className="pointer-events-none absolute right-2 rounded border border-[var(--border-subtle)] bg-[var(--bg-panel)] px-1.5 py-0.5 text-[length:var(--font-meta)] text-[var(--text-3)]"
              >
                {formatModShortcut("F", isMac)}
              </span>
            )}
          </div>
          {isSourcesDraftMode && (
            <button
              type="button"
              onClick={commitSourcesDraft}
              aria-label="Search sessions in Sessions view"
              className="min-h-[28px] shrink-0 rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-2 text-[length:var(--font-meta)] text-[var(--text-1)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-selected)]"
            >
              Go
            </button>
          )}
        </div>
      ) : (
        <div ref={searchPopoverRef} className="relative flex shrink-0 items-center">
          <button
            ref={searchTriggerRef}
            type="button"
            onClick={() => {
              setOpenMenu("none");
              setSearchExpanded((v) => !v);
            }}
            aria-expanded={searchExpanded}
            aria-label={effectiveSearchValue ? `Search sessions: ${effectiveSearchValue}` : "Search sessions"}
            title={`Search sessions (${formatModShortcut("F", isMac)})`}
            className={`flex min-h-[28px] items-center gap-1.5 rounded-[var(--radius-sm)] border px-2 text-[length:var(--font-meta)] transition-colors ${
              effectiveSearchValue || searchExpanded
                ? "border-[var(--border-control-hi)] bg-[var(--bg-selected)] text-[var(--text-1)]"
                : "border-[var(--border-control)] bg-[var(--bg-raised)] text-[var(--text-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
            }`}
          >
            <Search className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
            {(effectiveSearchValue || !minimalTopbar) && (
              <span className="max-w-[5.625rem] truncate">{effectiveSearchValue || "Search"}</span>
            )}
          </button>

          {searchExpanded && (
            <div
              role="search"
              className="absolute left-0 top-full z-40 mt-1.5 flex w-[20rem] max-w-[calc(100vw-24px)] items-center gap-1.5 rounded-[var(--radius-md)] border border-[var(--border-control)] bg-[var(--bg-panel)] p-2 shadow-2xl"
            >
              <div className="relative flex flex-1 items-center">
                <Search
                  className="pointer-events-none absolute left-2.5 h-3.5 w-3.5 text-[var(--text-3)]"
                  aria-hidden="true"
                />
                <input
                  ref={searchInputRef}
                  type="text"
                  aria-label="Search sessions"
                  value={effectiveSearchValue}
                  onChange={(e) => handleEffectiveSearchChange(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Escape") {
                      e.preventDefault();
                      e.stopPropagation();
                      if (isSourcesDraftMode) setSourcesDraft(search);
                      setSearchExpanded(false);
                      searchTriggerRef.current?.focus();
                    } else if (e.key === "Enter" && isSourcesDraftMode) {
                      e.preventDefault();
                      commitSourcesDraft();
                    }
                  }}
                  placeholder={
                    isSourcesDraftMode
                      ? "Search sessions (Enter to open Sessions)…"
                      : "Search title, model, project, agent, ID…"
                  }
                  className="h-7 w-full rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-app)] text-ellipsis pl-8 pr-7 text-[length:var(--font-meta)] text-[var(--text-1)] placeholder-[var(--text-3)]"
                />
                {effectiveSearchValue && (
                  <button
                    type="button"
                    onClick={() => handleEffectiveSearchChange("")}
                    aria-label="Clear search"
                    className="absolute right-1 flex h-6 w-6 items-center justify-center rounded text-[var(--text-3)] hover:text-[var(--text-1)]"
                  >
                    <X className="h-3.5 w-3.5" aria-hidden="true" />
                  </button>
                )}
              </div>
              {isSourcesDraftMode && (
                <button
                  type="button"
                  onClick={commitSourcesDraft}
                  aria-label="Search sessions in Sessions view"
                  className="min-h-[28px] shrink-0 rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-selected)] px-2 text-[length:var(--font-meta)] text-[var(--text-1)]"
                >
                  Go
                </button>
              )}
              <button
                type="button"
                onClick={() => {
                  setSearchExpanded(false);
                  searchTriggerRef.current?.focus();
                }}
                aria-label="Close search"
                className="flex h-7 w-7 shrink-0 items-center justify-center rounded border border-[var(--border-control)] bg-[var(--bg-raised)] text-[var(--text-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
              >
                <X className="h-3.5 w-3.5" aria-hidden="true" />
              </button>
            </div>
          )}
        </div>
      )}

      {/* Single global entry to Running & open (never two conflicting pills) */}
      <button
        type="button"
        onClick={onJumpLive}
        aria-label={runningSummaryAria}
        title={`${runningSummaryAria}. Keeps other active filters.`}
        className={`flex min-h-[28px] shrink-0 items-center gap-1.5 whitespace-nowrap rounded-[var(--radius-sm)] border px-2 text-[length:var(--font-meta)] font-medium transition-colors ${
          isHot
            ? "border-[var(--state-running)]/50 bg-[var(--state-running-bg)] text-[var(--state-running)] hover:brightness-110"
            : "border-[var(--border-control)] bg-[var(--bg-raised)] text-[var(--text-2)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
        }`}
      >
        <span
          aria-hidden="true"
          className={`h-2 w-2 shrink-0 rounded-full ${
            anyRunning
              ? "bg-[var(--state-running)]"
              : anyOpen
                ? "border border-[var(--state-running)]"
                : "bg-[var(--text-3)]"
          }`}
        />
        <span className="font-mono-num">
          {compactCounts
            ? `${runningCount}r · ${openCount}o`
            : `${runningCount} running · ${openCount} open`}
        </span>
      </button>

      {/* Right-hand controls */}
      <div ref={menuContainerRef} className="ml-auto flex shrink-0 items-center gap-1.5">
        {/* Single auto-refresh switch */}
        <button
          type="button"
          onClick={onToggleLivePaused}
          aria-pressed={!livePaused}
          aria-label={livePaused ? "Auto-refresh paused" : "Auto-refresh on"}
          title={
            livePaused
              ? "Auto-refresh paused (agents keep running). Click to resume and catch up, or press F5 to refresh once."
              : "Auto-refresh on. Click to pause automatic updates (agents keep running)."
          }
          className={`flex min-h-[28px] shrink-0 items-center gap-1.5 whitespace-nowrap rounded-[var(--radius-sm)] border px-2 text-[length:var(--font-meta)] font-medium transition-colors ${
            livePaused
              ? "border-[var(--state-warn)]/60 bg-[var(--state-warn-bg)] text-[var(--state-warn)] hover:brightness-110"
              : "border-[var(--border-control)] bg-[var(--bg-raised)] text-[var(--text-1)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-hover)]"
          }`}
        >
          <span
            aria-hidden="true"
            className={`h-1.5 w-1.5 shrink-0 rounded-full transition-transform ${
              livePaused
                ? "bg-[var(--state-warn)]"
                : livePulse
                  ? "scale-125 bg-[var(--state-running)] shadow-[0_0_8px_#5fd4b6]"
                  : "bg-[var(--state-running)]"
            }`}
          />
          <span className={minimalTopbar ? "sr-only" : undefined}>
            {compactCounts
              ? livePaused
                ? "Paused"
                : "Sync on"
              : livePaused
                ? "Auto-refresh paused"
                : "Auto-refresh on"}
          </span>
        </button>

        {!collapseActionsToMore ? (
          <>
            {/* View menu */}
            <div className="relative">
              <button
                ref={viewTriggerRef}
                type="button"
                onClick={() => setOpenMenu((m) => (m === "view" ? "none" : "view"))}
                aria-haspopup="menu"
                aria-expanded={openMenu === "view"}
                className={`flex min-h-[28px] items-center gap-1 rounded-[var(--radius-sm)] border px-2 text-[length:var(--font-meta)] transition-colors ${
                  openMenu === "view"
                    ? "border-[var(--border-control-hi)] bg-[var(--bg-selected)] text-[var(--text-1)]"
                    : "border-[var(--border-control)] bg-[var(--bg-raised)] text-[var(--text-2)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
                }`}
              >
                <SlidersHorizontal className="h-3.5 w-3.5" aria-hidden="true" />
                <span>View</span>
                <ChevronDown className="h-3 w-3 text-[var(--text-3)]" aria-hidden="true" />
              </button>
              {openMenu === "view" && (
                <div
                  ref={menuListRef}
                  role="menu"
                  aria-label="View options"
                  onKeyDown={handleMenuKeyDown}
                  className="absolute right-0 top-full z-40 mt-1.5 w-72 max-h-[calc(100vh-5rem)] overflow-y-auto rounded-[var(--radius-md)] border border-[var(--border-control)] bg-[var(--bg-panel)] py-1 shadow-2xl"
                >
                  {renderViewCheckItems()}
                </div>
              )}
            </div>

            {/* Export menu */}
            <div className="relative">
              <button
                ref={exportTriggerRef}
                type="button"
                onClick={() => setOpenMenu((m) => (m === "export" ? "none" : "export"))}
                aria-haspopup="menu"
                aria-expanded={openMenu === "export"}
                title="Export filtered session metadata"
                className={`flex min-h-[28px] items-center gap-1 rounded-[var(--radius-sm)] border px-2 text-[length:var(--font-meta)] transition-colors ${
                  openMenu === "export"
                    ? "border-[var(--border-control-hi)] bg-[var(--bg-selected)] text-[var(--text-1)]"
                    : "border-[var(--border-control)] bg-[var(--bg-raised)] text-[var(--text-2)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
                }`}
              >
                <Download className="h-3.5 w-3.5" aria-hidden="true" />
                <span>Export</span>
                <ChevronDown className="h-3 w-3 text-[var(--text-3)]" aria-hidden="true" />
              </button>
              {openMenu === "export" && (
                <div
                  ref={menuListRef}
                  role="menu"
                  aria-label="Export options"
                  onKeyDown={handleMenuKeyDown}
                  className="absolute right-0 top-full z-40 mt-1.5 w-44 max-h-[calc(100vh-5rem)] overflow-y-auto rounded-[var(--radius-md)] border border-[var(--border-control)] bg-[var(--bg-panel)] py-1 shadow-2xl"
                >
                  <button
                    type="button"
                    role="menuitem"
                    onClick={() => {
                      setOpenMenu("none");
                      onExportCsv();
                    }}
                    className="block min-h-[28px] w-full px-3 py-1.5 text-left text-[length:var(--font-meta)] text-[var(--text-1)] hover:bg-[var(--bg-selected)]"
                  >
                    Export CSV…
                  </button>
                  <button
                    type="button"
                    role="menuitem"
                    onClick={() => {
                      setOpenMenu("none");
                      onExportJson();
                    }}
                    className="block min-h-[28px] w-full px-3 py-1.5 text-left text-[length:var(--font-meta)] text-[var(--text-1)] hover:bg-[var(--bg-selected)]"
                  >
                    Export JSON…
                  </button>
                </div>
              )}
            </div>

            <button
              type="button"
              onClick={onOpenCommandPalette}
              aria-label={`Open command palette (${formatModShortcut("K", isMac)})`}
              title={`Command Palette (${formatModShortcut("K", isMac)})`}
              className="font-mono-num flex min-h-[28px] items-center gap-1 rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] px-2 text-[length:var(--font-meta)] text-[var(--text-2)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
            >
              <span>{formatModShortcut("K", isMac)}</span>
            </button>

            <button
              type="button"
              onClick={onRefresh}
              aria-label="Refresh sessions"
              title="Refresh now (F5)"
              className="flex h-7 w-7 items-center justify-center rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] text-[var(--text-2)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
            >
              <RefreshCw
                className={`h-3.5 w-3.5 ${refreshing ? "animate-spin text-[var(--state-running)]" : ""}`}
                aria-hidden="true"
              />
            </button>

            <button
              type="button"
              onClick={onOpenShortcuts}
              aria-label="Keyboard shortcuts"
              title="Keyboard shortcuts (F1)"
              className="flex h-7 w-7 items-center justify-center rounded-[var(--radius-sm)] border border-[var(--border-control)] bg-[var(--bg-raised)] text-[var(--text-2)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-1)]"
            >
              <HelpCircle className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          </>
        ) : (
          /* Compact overflow menu holding View, Export, Palette, Refresh, and Shortcuts cleanly */
          <div className="relative">
            <button
              ref={moreTriggerRef}
              type="button"
              onClick={() => setOpenMenu((m) => (m === "more" ? "none" : "more"))}
              aria-haspopup="menu"
              aria-expanded={openMenu === "more"}
              aria-label="More actions"
              className={`flex min-h-[28px] items-center gap-1 rounded-[var(--radius-sm)] border px-2 text-[length:var(--font-meta)] font-medium transition-colors ${
                openMenu === "more"
                  ? "border-[var(--border-control-hi)] bg-[var(--bg-selected)] text-[var(--text-1)]"
                  : "border-[var(--border-control)] bg-[var(--bg-raised)] text-[var(--text-1)] hover:border-[var(--border-control-hi)] hover:bg-[var(--bg-hover)]"
              }`}
            >
              <MoreHorizontal className="h-3.5 w-3.5" aria-hidden="true" />
              <span className={minimalTopbar ? "sr-only" : undefined}>More</span>
            </button>

            {openMenu === "more" && (
              <div
                ref={menuListRef}
                role="menu"
                aria-label="More actions"
                onKeyDown={handleMenuKeyDown}
                className="absolute right-0 top-full z-40 mt-1.5 w-72 max-h-[calc(100vh-5rem)] overflow-y-auto rounded-[var(--radius-md)] border border-[var(--border-control)] bg-[var(--bg-panel)] py-1 shadow-2xl"
              >
                <div className="px-3 py-1 text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
                  View
                </div>
                {renderViewCheckItems()}
                <div className="my-1 border-t border-[var(--border-subtle)]" />
                <div className="px-3 py-1 text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
                  Export
                </div>
                <MenuActionItem
                  label="Export CSV…"
                  onClick={() => {
                    setOpenMenu("none");
                    onExportCsv();
                  }}
                />
                <MenuActionItem
                  label="Export JSON…"
                  onClick={() => {
                    setOpenMenu("none");
                    onExportJson();
                  }}
                />
                <div className="my-1 border-t border-[var(--border-subtle)]" />
                <MenuActionItem
                  label="Refresh now"
                  shortcut="F5"
                  onClick={() => {
                    setOpenMenu("none");
                    onRefresh();
                  }}
                />
                <MenuActionItem
                  label="Command Palette"
                  shortcut={formatModShortcut("K", isMac)}
                  onClick={() => {
                    setOpenMenu("none");
                    onOpenCommandPalette();
                  }}
                />
                <MenuActionItem
                  label="Keyboard shortcuts"
                  shortcut="F1"
                  onClick={() => {
                    setOpenMenu("none");
                    onOpenShortcuts();
                  }}
                />
              </div>
            )}
          </div>
        )}
      </div>
    </header>
  );
}

function MenuCheckItem({
  label,
  checked,
  shortcut,
  description,
  onClick,
}: {
  label: string;
  checked: boolean;
  shortcut?: string;
  description?: string;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      role="menuitemcheckbox"
      aria-checked={checked}
      onClick={onClick}
      className="flex min-h-[28px] w-full flex-col px-3 py-1.5 text-left text-[length:var(--font-meta)] text-[var(--text-1)] hover:bg-[var(--bg-selected)]"
    >
      <div className="flex w-full items-center justify-between gap-2">
        <span className="flex items-center gap-2">
          <span className="inline-flex h-3.5 w-3.5 shrink-0 items-center justify-center">
            {checked && <Check className="h-3.5 w-3.5 text-[var(--state-running)]" aria-hidden="true" />}
          </span>
          <span>{label}</span>
        </span>
        {shortcut && (
          <span className="font-mono-num shrink-0 text-[length:var(--font-meta)] text-[var(--text-3)]">
            {shortcut}
          </span>
        )}
      </div>
      {description && (
        <span className="mt-0.5 pl-5.5 text-[length:var(--font-meta)] leading-snug text-[var(--text-3)]">
          {description}
        </span>
      )}
    </button>
  );
}

function MenuActionItem({
  label,
  shortcut,
  onClick,
}: {
  label: string;
  shortcut?: string;
  onClick: () => void;
}) {
  return (
    <button
      type="button"
      role="menuitem"
      onClick={onClick}
      className="flex min-h-[28px] w-full items-center justify-between gap-2 px-3 py-1.5 text-left text-[length:var(--font-meta)] text-[var(--text-1)] hover:bg-[var(--bg-selected)]"
    >
      <span className="pl-5.5">{label}</span>
      {shortcut && (
        <span className="font-mono-num shrink-0 text-[length:var(--font-meta)] text-[var(--text-3)]">
          {shortcut}
        </span>
      )}
    </button>
  );
}
