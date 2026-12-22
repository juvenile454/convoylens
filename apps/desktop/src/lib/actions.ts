import type { MainView } from "./types";

export interface ActionShortcut {
  key: string;
  mod?: boolean;
  alt?: boolean;
  /** Human-readable display string formatted for the current OS (Ctrl vs ⌘). */
  display: string;
}

export interface AppAction {
  id: string;
  group: "Views" | "Period" | "View" | "Actions" | "Privacy" | "Export" | "Filter Source" | "Filter Project";
  label: string;
  shortcut?: ActionShortcut;
  /** Views where this action is active; "all" means every view. */
  views: MainView[] | "all";
  available: boolean;
  checked?: boolean;
  hint?: string;
  execute: () => void;
}

export function isMacPlatform(nav?: Pick<Navigator, "platform" | "userAgent">): boolean {
  const target = nav ?? (typeof navigator !== "undefined" ? navigator : undefined);
  if (!target) return false;
  const probe = `${target.platform ?? ""} ${target.userAgent ?? ""}`;
  return /Mac|iPhone|iPad|iPod/i.test(probe);
}

export function formatModShortcut(key: string, isMac: boolean): string {
  return isMac ? `⌘${key}` : `Ctrl+${key}`;
}

export function formatAltRange(start: number, end: number, isMac: boolean): string {
  return isMac ? `⌥${start} … ⌥${end}` : `Alt+${start} … Alt+${end}`;
}

export interface ShortcutGuideEntry {
  id: string;
  keys: string;
  description: string;
  scope?: string;
}

/**
 * Shared shortcut documentation derived from the same OS modifier rules as the
 * action registry, menus, and global key handler.
 */
export function getShortcutGuide(isMac: boolean): ShortcutGuideEntry[] {
  const mod = (k: string) => formatModShortcut(k, isMac);
  return [
    { id: "palette", keys: mod("K"), description: "Open Command Palette" },
    { id: "search", keys: mod("F"), description: "Focus search (local project search when Projects lists projects, session search elsewhere)" },
    { id: "refresh", keys: "F5", description: "Force refresh all adapters" },
    { id: "sidebar", keys: mod("B"), description: "Toggle Filters panel", scope: "Sessions, Projects, Analytics" },
    { id: "inspector", keys: mod("I"), description: "Toggle Inspector panel", scope: "Sessions" },
    { id: "timeline", keys: mod("T"), description: "Toggle Timeline panel", scope: "Sessions" },
    { id: "tree-nav", keys: "↑ / ↓", description: "Move selection in Session Tree", scope: "Sessions" },
    { id: "tree-expand", keys: "← / →", description: "Collapse / expand tree node or jump to parent", scope: "Sessions" },
    { id: "tree-open", keys: "Enter", description: "Toggle node with children, or open details on a leaf", scope: "Sessions" },
    { id: "sort", keys: formatAltRange(1, 7, isMac), description: "Sort columns (Session → Context)", scope: "Sessions" },
    { id: "escape", keys: "Escape", description: "Close active editor/menu/dialog, or clear selection" },
    { id: "help", keys: "F1", description: "Show keyboard shortcuts" },
  ];
}

export function isActionAvailableInView(action: Pick<AppAction, "views" | "available">, activeView: MainView): boolean {
  if (!action.available) return false;
  return action.views === "all" || action.views.includes(activeView);
}
