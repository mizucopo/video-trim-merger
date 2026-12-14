import { invoke } from "@tauri-apps/api/core";
import type { Update } from "@tauri-apps/plugin-updater";

export function legacySkippedVersion(): string | null {
  try {
    return localStorage.getItem("tauri-updater.skipped-version");
  } catch {
    return null;
  }
}

export function shouldOfferUpdate(update: Update): Promise<boolean> {
  return invoke("should_offer_update", { rid: update.rid, legacySkip: legacySkippedVersion() });
}

export function skipUpdate(update: Update): Promise<void> {
  return invoke("skip_update", { rid: update.rid, version: update.version });
}
