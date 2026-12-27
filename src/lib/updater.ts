import { invoke, Resource } from "@tauri-apps/api/core";

import type { mountGui } from "./tauri-gui.js";
import { createUpdateDialog, type UpdateDialogOptions } from "./update-dialog.js";

type Update = { rid: number; currentVersion: string; version: string; skipped: boolean };
type UpdaterOptions = UpdateDialogOptions & {
  gui?: Pick<ReturnType<typeof mountGui>, "version" | "versionBadge" | "notify">;
};

function legacySkippedVersion(): string | null {
  try {
    return localStorage.getItem("tauri-updater.skipped-version");
  } catch {
    return null;
  }
}

function bindVersion(gui: NonNullable<UpdaterOptions["gui"]>, check: () => void) {
  const action = document.createElement("button");
  action.type = "button";
  action.textContent = "v" + gui.version;
  const tip = document.createElement("span");
  tip.className = "gui-tip";
  tip.setAttribute("aria-hidden", "true");
  gui.versionBadge.replaceChildren(action, tip);
  action.addEventListener("click", () => {
    // WebKit does not focus buttons on pointer clicks. Return here after dismissal.
    action.focus();
    check();
  });
  return (label: string) => {
    action.setAttribute("aria-label", label + " (v" + gui.version + ")");
    tip.textContent = label;
  };
}

// Call once after mounting the main window. Refresh when busy state or language changes.
export function startUpdater(isBusy: () => boolean, options: UpdaterOptions = {}): () => void {
  const { gui, translate: t = (message: string) => message } = options;
  let pending: { manual: boolean } | undefined;
  let refreshDialog: (() => void) | undefined;
  let notice: HTMLDialogElement | undefined;

  async function check(manual: boolean): Promise<void> {
    if (refreshDialog || notice?.open) return;
    if (pending) {
      // A click during startup uses that same response, including a skipped offer.
      pending.manual ||= manual;
      return;
    }
    pending = { manual };
    const update = await invoke<Update | null>("check_update", {
      legacySkip: legacySkippedVersion(),
    }).catch(() => undefined);
    const requested = pending.manual;
    pending = undefined;

    if (!update) {
      if (!requested || !gui) return;
      refreshDialog = () => {
        if (isBusy()) return;
        refreshDialog = undefined;
        notice = gui.notify(
          update === null
            ? {
                title: t("最新版を使用しています"),
                message: t("現在のバージョン：{version}").replace("{version}", "v" + gui.version),
              }
            : {
                title: t("バージョンを確認できませんでした"),
                message: t("時間をおいて、もう一度お試しください。"),
              },
        );
      };
      refreshDialog();
      return;
    }
    const { rid, version, currentVersion } = update;
    const offer = new Resource(rid);
    if (update.skipped && !requested) {
      void offer.close().catch(() => {});
      return;
    }
    refreshDialog = createUpdateDialog({
      ...options,
      currentVersion,
      version,
      isBusy,
      onDismiss() {
        refreshDialog = undefined;
        void offer.close().catch(() => {});
      },
      onSkip: () => invoke("skip_update", { rid, version }),
      onDownload: () => invoke("download_update", { rid }),
    });
  }

  const setLabel = gui && bindVersion(gui, () => void check(true));
  function refresh() {
    setLabel?.(t("新しいバージョンを確認"));
    refreshDialog?.();
  }
  refresh();
  void check(false);
  return refresh;
}
