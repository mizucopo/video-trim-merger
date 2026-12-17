import { invoke, Resource } from "@tauri-apps/api/core";
import { check, type Update } from "@tauri-apps/plugin-updater";

import { createUpdateDialog, type UpdateDialogOptions } from "./update-dialog.js";
import { shouldOfferUpdate, skipUpdate } from "./update-preferences.js";

function updateDialog(update: Update, isBusy: () => boolean, options: UpdateDialogOptions) {
  let download: Resource | undefined;
  return createUpdateDialog({
    appName: "Video Trim Merger",
    ...options,
    currentVersion: update.currentVersion,
    version: update.version,
    isBusy,
    onDismiss() {
      void download?.close().catch(() => {});
      void update.close().catch(() => {});
    },
    onSkip: () => skipUpdate(update),
    async onPrimary({ progress, interrupted }) {
      progress("アップデート中…");
      download ??= new Resource(await invoke<number>("download_update", { rid: update.rid }));
      if (interrupted()) {
        progress("作業が終わってから、もう一度更新を選んでください。");
        return;
      }
      await invoke("install_update", { rid: download.rid });
    },
  });
}

// Call once after mounting the main window. Refresh when busy state or language changes.
export function startUpdater(isBusy: () => boolean, options: UpdateDialogOptions = {}): () => void {
  let refresh: (() => void) | undefined;

  async function checkOnce(): Promise<void> {
    let update: Update | null = null;
    try {
      update = await check({ timeout: 5_000 });
      if (!update) return;
      if (await shouldOfferUpdate(update)) {
        refresh = updateDialog(update, isBusy, options);
        return;
      }
    } catch {
      // Startup checks are best effort.
    }
    await update?.close().catch(() => {});
  }

  void checkOnce();
  return () => refresh?.();
}
