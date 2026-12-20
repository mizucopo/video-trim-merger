import { invoke, Resource } from "@tauri-apps/api/core";

import { createUpdateDialog, type UpdateDialogOptions } from "./update-dialog.js";

type Update = { rid: number; currentVersion: string; version: string };

function legacySkippedVersion(): string | null {
  try {
    return localStorage.getItem("tauri-updater.skipped-version");
  } catch {
    return null;
  }
}

// Call once after mounting the main window. Refresh when busy state or language changes.
export function startUpdater(isBusy: () => boolean, options: UpdateDialogOptions = {}): () => void {
  let refresh: (() => void) | undefined;

  async function checkOnce(): Promise<void> {
    const update = await invoke<Update | null>("check_update", {
      legacySkip: legacySkippedVersion(),
    }).catch(() => null);
    if (!update) return;
    const { rid, version, currentVersion } = update;
    const offer = new Resource(rid);
    refresh = createUpdateDialog({
      ...options,
      currentVersion,
      version,
      isBusy,
      onDismiss() {
        void offer.close().catch(() => {});
      },
      onSkip: () => invoke("skip_update", { rid, version }),
      onDownload: () => invoke("download_update", { rid }),
    });
  }

  void checkOnce();
  return () => refresh?.();
}
