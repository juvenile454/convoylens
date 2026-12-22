import { Search } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { formatModShortcut, isMacPlatform } from "../lib/actions";
import type { MainView, Period, ViewPayload, ViewState } from "../lib/types";

interface CommandItem {
  id: string;
  group: string;
  label: string;
  hint?: string;
  /** True when the action transfers focus to a newly mounted control (suppresses focus restore). */
  transfersFocus?: boolean;
  action: () => void;
}

interface CommandPaletteProps {
  open: boolean;
  onClose: () => void;
  activeView?: MainView;
  payload: ViewPayload | null;
  showTaskLabels: boolean;
  onChangeView: (v: MainView) => void;
  onUpdateView: (patch: Partial<ViewState>) => void;
  onRequestCustomPeriod?: () => void;
  onRefresh: () => void;
  onRefreshPrices: () => void;
  onToggleSidebar?: () => void;
  onToggleTimeline: () => void;
  onToggleInspector: () => void;
  onToggleTaskLabels: () => void;
  onExportCsv: () => void;
  onExportJson: () => void;
}

export function CommandPalette({
  open,
  onClose,
  activeView = "sessions",
  payload,
  showTaskLabels,
  onChangeView,
  onUpdateView,
  onRequestCustomPeriod,
  onRefresh,
  onRefreshPrices,
  onToggleSidebar,
  onToggleTimeline,
  onToggleInspector,
  onToggleTaskLabels,
  onExportCsv,
  onExportJson,
}: CommandPaletteProps) {
  const isMac = useMemo(() => isMacPlatform(), []);
  const [query, setQuery] = useState("");
  const [idx, setIdx] = useState(0);
  const dialogRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const itemRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const restoreFocusRef = useRef<HTMLElement | null>(null);
  const suppressRestoreRef = useRef(false);

  useEffect(() => {
    if (open) {
      suppressRestoreRef.current = false;
      // If focus sits in an open menu (which closes as the palette takes focus), return to that
      // menu's persistent trigger instead of the soon-removed menu item.
      const active = document.activeElement;
      const menuTrigger =
        active instanceof HTMLElement && active.closest('[role="menu"]')
          ? document.querySelector<HTMLElement>('[aria-haspopup="menu"][aria-expanded="true"]')
          : null;
      restoreFocusRef.current =
        menuTrigger ?? (active instanceof HTMLElement && active !== document.body ? active : null);
      setQuery("");
      setIdx(0);
      inputRef.current?.focus();
    } else if (restoreFocusRef.current) {
      // Restore only when nothing else claimed focus meanwhile (e.g. a drawer opened by the
      // executed command moved focus into itself in its layout effect).
      const active = document.activeElement;
      const focusUnclaimed =
        active === null ||
        active === document.body ||
        (dialogRef.current !== null && dialogRef.current.contains(active));
      if (!suppressRestoreRef.current && focusUnclaimed) {
        restoreFocusRef.current.focus();
      }
      restoreFocusRef.current = null;
      suppressRestoreRef.current = false;
    }
  }, [open]);

  const runItem = (item: CommandItem) => {
    if (item.transfersFocus) {
      suppressRestoreRef.current = true;
      restoreFocusRef.current = null;
    }
    onClose();
    item.action();
  };

  const commands = useMemo<CommandItem[]>(() => {
    const list: CommandItem[] = [
      {
        id: "v-sessions",
        group: "Views",
        label: "Go to Sessions",
        action: () => onChangeView("sessions"),
      },
      {
        id: "v-projects",
        group: "Views",
        label: "Go to Projects",
        action: () => onChangeView("projects"),
      },
      {
        id: "v-analytics",
        group: "Views",
        label: "Go to Analytics",
        action: () => onChangeView("analytics"),
      },
      {
        id: "v-sources",
        group: "Views",
        label: "Go to Sources & Diagnostics",
        action: () => onChangeView("sources"),
      },
      ...(activeView !== "sources"
        ? [
            ...(
              [
                ["live", "Running & open"],
                ["1h", "Last hour"],
                ["24h", "Last 24 hours"],
                ["7d", "Last 7 days"],
                ["all", "All time"],
              ] as [Period, string][]
            ).map(([p, label]) => ({
              id: `p-${p}`,
              group: "Period",
              label: `Period: ${label}`,
              action: () => onUpdateView({ period: p }),
            })),
            ...(onRequestCustomPeriod
              ? [
                  {
                    id: "p-custom",
                    group: "Period",
                    label: "Period: Custom…",
                    transfersFocus: true,
                    action: onRequestCustomPeriod,
                  },
                ]
              : []),
          ]
        : []),
      {
        id: "a-refresh",
        group: "Actions",
        label: "Refresh sessions now",
        hint: "F5",
        action: onRefresh,
      },
      {
        id: "a-prices",
        group: "Actions",
        label: "Open OpenRouter price catalog in Sources",
        action: onRefreshPrices,
      },
      ...(activeView !== "sources" && onToggleSidebar
        ? [
            {
              id: "a-sidebar",
              group: "View",
              label: "Toggle Filters panel",
              hint: formatModShortcut("B", isMac),
              action: onToggleSidebar,
            },
          ]
        : []),
      ...(activeView === "sessions"
        ? [
            {
              id: "a-timeline",
              group: "View",
              label: "Toggle Timeline panel",
              hint: formatModShortcut("T", isMac),
              action: onToggleTimeline,
            },
            {
              id: "a-inspector",
              group: "View",
              label: "Toggle Inspector panel",
              hint: formatModShortcut("I", isMac),
              action: onToggleInspector,
            },
          ]
        : []),
      {
        id: "a-task-labels",
        group: "Privacy",
        label: showTaskLabels ? "Hide subagent task labels" : "Show subagent task labels",
        hint: showTaskLabels ? "visible" : "hidden",
        action: onToggleTaskLabels,
      },
      {
        id: "a-csv",
        group: "Export",
        label: "Export filtered sessions as CSV…",
        action: onExportCsv,
      },
      {
        id: "a-json",
        group: "Export",
        label: "Export filtered sessions as JSON…",
        action: onExportJson,
      },
    ];

    if (payload) {
      for (const h of payload.source_health.filter((s) => s.detected)) {
        list.push({
          id: `src:${h.source}`,
          group: "Filter Source",
          label: `Filter source: ${h.source}`,
          hint: `${h.sessions} ${h.sessions === 1 ? "session" : "sessions"}`,
          action: () => {
            onChangeView("sessions");
            onUpdateView({ source: h.source });
          },
        });
      }
      // Include ALL delivered project facets before searching (limit 14 applies AFTER search!)
      // Collision-free IDs distinguish empty-string unassigned from a literal project named "Unassigned / Scratch"
      for (const proj of payload.facets.project) {
        const isUnassigned = proj.name === "";
        const label = isUnassigned ? "Unassigned / Scratch" : proj.name;
        list.push({
          id: isUnassigned ? "proj:__unassigned__" : `proj:named:${proj.name}`,
          group: "Filter Project",
          label: `Filter project: ${label}`,
          // Unassigned shares its display label with a possible literal project name; the hint disambiguates.
          hint: isUnassigned ? `${proj.count} · no project` : `${proj.count}`,
          action: () => {
            onChangeView("sessions");
            onUpdateView({ project: proj.name });
          },
        });
      }
    }
    return list;
  }, [
    isMac,
    activeView,
    payload,
    showTaskLabels,
    onChangeView,
    onUpdateView,
    onRequestCustomPeriod,
    onRefresh,
    onRefreshPrices,
    onToggleSidebar,
    onToggleTimeline,
    onToggleInspector,
    onToggleTaskLabels,
    onExportCsv,
    onExportJson,
  ]);

  const matches = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return commands.slice(0, 14);
    return commands
      .filter((c) => `${c.group} ${c.label}`.toLowerCase().includes(q))
      .slice(0, 14);
  }, [commands, query]);

  const safeIdx = matches.length === 0 ? 0 : Math.min(idx, matches.length - 1);

  useEffect(() => {
    if (!open) return;
    const el = itemRefs.current[safeIdx];
    if (el && typeof el.scrollIntoView === "function") {
      el.scrollIntoView({ block: "nearest" });
    }
  }, [open, safeIdx]);

  if (!open) return null;

  const trapFocus = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (e.key !== "Tab" || !dialogRef.current) return;
    const focusables = dialogRef.current.querySelectorAll<HTMLElement>(
      'input, button:not([disabled]), [tabindex]:not([tabindex="-1"])',
    );
    if (focusables.length === 0) return;
    const first = focusables[0];
    const last = focusables[focusables.length - 1];
    if (e.shiftKey && document.activeElement === first) {
      e.preventDefault();
      last.focus();
    } else if (!e.shiftKey && document.activeElement === last) {
      e.preventDefault();
      first.focus();
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-start justify-center bg-black/60 pt-24"
      onClick={onClose}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label="Command palette"
        onKeyDown={trapFocus}
        className="w-full max-w-lg overflow-hidden rounded-[var(--radius-md)] border border-[var(--border-control)] bg-[var(--bg-panel)] shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center border-b border-[var(--border-subtle)] px-3 py-2.5">
          <Search className="mr-2 h-4 w-4 text-[var(--text-3)]" aria-hidden="true" />
          <input
            ref={inputRef}
            type="text"
            aria-label="Command palette search"
            aria-controls="command-palette-list"
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setIdx(0);
            }}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                e.stopPropagation();
                onClose();
              } else if (e.key === "ArrowDown") {
                e.preventDefault();
                if (matches.length > 0) {
                  setIdx((i) => Math.min(matches.length - 1, Math.max(0, i) + 1));
                }
              } else if (e.key === "ArrowUp") {
                e.preventDefault();
                if (matches.length > 0) {
                  setIdx((i) => Math.max(0, i - 1));
                }
              } else if (e.key === "Enter" && matches[safeIdx]) {
                e.preventDefault();
                runItem(matches[safeIdx]);
              }
            }}
            placeholder="Type a command, source, or active project facet…"
            className="w-full bg-transparent text-[length:var(--font-table)] text-[var(--text-1)] placeholder-[var(--text-3)] focus:outline-none"
          />
        </div>
        <div
          id="command-palette-list"
          role="listbox"
          aria-label="Matching commands"
          className="max-h-72 overflow-y-auto py-1"
        >
          {matches.length === 0 ? (
            <div className="px-4 py-6 text-center text-[length:var(--font-table)] text-[var(--text-3)]">
              No matching commands
            </div>
          ) : (
            matches.map((item, i) => (
              <button
                key={item.id}
                ref={(el) => {
                  itemRefs.current[i] = el;
                }}
                type="button"
                role="option"
                aria-selected={i === safeIdx}
                onMouseEnter={() => setIdx(i)}
                onClick={() => runItem(item)}
                className={`flex w-full items-center justify-between px-3.5 py-2 text-left text-[length:var(--font-table)] ${
                  i === safeIdx
                    ? "bg-[var(--bg-selected)] text-[var(--text-1)]"
                    : "text-[var(--text-2)] hover:bg-[var(--bg-hover)]"
                }`}
              >
                <div className="min-w-0 truncate pr-2">
                  <span className="mr-2 text-[length:var(--font-meta)] font-semibold tracking-wider text-[var(--text-3)] uppercase">
                    {item.group}
                  </span>
                  <span>{item.label}</span>
                </div>
                {item.hint && (
                  <span className="font-mono-num shrink-0 text-[length:var(--font-meta)] text-[var(--text-3)]">
                    {item.hint}
                  </span>
                )}
              </button>
            ))
          )}
        </div>
      </div>
    </div>
  );
}
