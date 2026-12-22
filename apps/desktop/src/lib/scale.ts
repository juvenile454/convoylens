/**
 * Single source of truth for display UI scaling and derived layout/row dimensions.
 *
 * Rust persists ui_scale in [0.75, 2.0]. The desktop UI clamps ONLY the rendered
 * display scale into [0.75, 1.5] without ever mutating or overwriting the stored value.
 */

export const MIN_DISPLAY_UI_SCALE = 0.75;
export const MAX_DISPLAY_UI_SCALE = 1.5;
export const CONTROL_MIN_TARGET_PX = 24;

export function effectiveUiScale(raw: number | null | undefined): number {
  if (raw === null || raw === undefined || !Number.isFinite(raw)) return 1.0;
  return Math.min(MAX_DISPLAY_UI_SCALE, Math.max(MIN_DISPLAY_UI_SCALE, raw));
}

export function scaledPx(basePx: number, scale: number): number {
  return Math.round(basePx * effectiveUiScale(scale));
}

/**
 * Virtualized SessionTree row height derived from density and effective UI scale.
 * Compact mode trims vertical padding rather than shrinking readable text.
 */
export function treeRowHeightPx(compact: boolean, scale: number): number {
  const s = effectiveUiScale(scale);
  const base = compact ? 28 : 34;
  return Math.max(CONTROL_MIN_TARGET_PX + 2, Math.round(base * s));
}

export function rootFontSizePercent(scale: number): string {
  return `${Math.round(effectiveUiScale(scale) * 100)}%`;
}
