import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  AppSettings,
  LocationChange,
  LocationRole,
  PricingStatus,
  ViewPayload,
  ViewState,
} from "./types";

export const isTauri = (): boolean =>
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

export async function getAppVersion(): Promise<string> {
  return invoke<string>("app_version");
}

export async function getSettings(): Promise<AppSettings> {
  return invoke<AppSettings>("get_settings");
}

export async function saveSettings(settings: AppSettings): Promise<void> {
  await invoke("save_settings_cmd", { settings });
}

export async function queryView(
  view: ViewState,
  forceRefresh = false,
): Promise<ViewPayload> {
  return invoke<ViewPayload>("query_view", { view, forceRefresh });
}

export async function refreshPrices(): Promise<PricingStatus> {
  return invoke<PricingStatus>("refresh_prices");
}

export async function exportView(
  view: ViewState,
  format: "csv" | "json",
  includeTaskLabels: boolean,
): Promise<number | null> {
  return invoke<number | null>("export_view", {
    view,
    format,
    includeTaskLabels,
  });
}

export async function setLivePaused(paused: boolean): Promise<void> {
  await invoke("set_live_paused", { paused });
}

/**
 * Add a custom agent location. The backend opens the native folder/file dialog itself; the
 * webview never sends a path. Cancelling the dialog resolves to `{ status: "cancelled" }`.
 */
export async function pickAgentLocation(
  adapterId: string,
  role: LocationRole,
): Promise<LocationChange> {
  return invoke<LocationChange>("pick_agent_location", { adapterId, role });
}

/** Remove a custom agent location by its stored path. */
export async function removeAgentLocation(
  adapterId: string,
  path: string,
): Promise<LocationChange> {
  return invoke<LocationChange>("remove_agent_location", { adapterId, path });
}

export async function listenSessionsUpdated(
  onUpdate: (fingerprint: string) => void,
): Promise<UnlistenFn> {
  return listen<string>("sessions:updated", (event) => {
    onUpdate(String(event.payload));
  });
}
