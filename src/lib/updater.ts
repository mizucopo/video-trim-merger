import { invoke, Resource } from "@tauri-apps/api/core";
import { check, type Update } from "@tauri-apps/plugin-updater";

import { shouldOfferUpdate, skipUpdate } from "./update-preferences.js";

function button(label: string): HTMLButtonElement {
  const element = document.createElement("button");
  element.type = "button";
  element.textContent = label;
  return element;
}

function updateDialog(update: Update, isBusy: () => boolean) {
  const dialog = document.createElement("dialog");
  const title = document.createElement("h2");
  const versions = document.createElement("p");
  const status = document.createElement("p");
  const later = button("あとで");
  const skip = button("このバージョンはスキップ");
  const apply = button("更新して再起動");
  const close = button("閉じる");
  const actions = [later, skip, apply, close];

  title.id = "tauri-updater-title";
  title.textContent = "アップデート";
  versions.textContent = `現在のバージョン ${update.currentVersion} → ${update.version}`;
  status.setAttribute("role", "status");
  dialog.setAttribute("aria-labelledby", title.id);
  dialog.append(title, versions);
  if (navigator.platform.startsWith("Mac")) {
    const notice = document.createElement("p");
    notice.textContent =
      "更新後に macOS が起動を止めた場合は、配布元を確認してから新版の起動を許可してください。";
    dialog.append(notice);
  }
  dialog.append(status, ...actions);

  let processing = false;
  let interrupted = false;
  let download: Resource | undefined;
  function setProcessing(value: boolean): void {
    processing = value;
    for (const action of actions) action.disabled = value;
  }

  function dismiss(): void {
    dialog.remove();
    void download?.close().catch(() => {});
    void update.close().catch(() => {});
  }

  dialog.addEventListener("cancel", (event) => {
    event.preventDefault();
    if (!processing) dismiss();
  });
  later.addEventListener("click", dismiss);
  close.addEventListener("click", dismiss);

  async function saveSkip(): Promise<void> {
    if (processing || !dialog.open) return;
    setProcessing(true);
    try {
      await skipUpdate(update);
      dismiss();
    } catch {
      status.textContent = "スキップするバージョンを保存できませんでした。";
      setProcessing(false);
    }
  }

  async function applyUpdate(): Promise<void> {
    if (processing || !dialog.open || isBusy()) return;
    setProcessing(true);
    interrupted = false;
    status.textContent = "アップデート中…";
    try {
      download ??= new Resource(await invoke<number>("download_update", { rid: update.rid }));
      if (interrupted || isBusy()) {
        status.textContent = "作業が終わってから、もう一度更新を選んでください。";
        return;
      }
      await invoke("install_update", { rid: download.rid });
    } catch (error) {
      status.textContent =
        typeof error === "string" ? error : "アップデートを適用できませんでした。";
    } finally {
      setProcessing(false);
    }
  }

  skip.addEventListener("click", () => void saveSkip());
  apply.addEventListener("click", () => void applyUpdate());
  return {
    dialog,
    pause() {
      interrupted = true;
      if (dialog.open) dialog.close();
    },
  };
}

// Call once after mounting the main window. Call the returned function whenever busy state changes.
export function startUpdater(isBusy: () => boolean): () => void {
  let pending: Update | null = null;
  let prompt: ReturnType<typeof updateDialog> | undefined;
  const refresh = (): void => {
    if (isBusy()) {
      prompt?.pause();
    } else if (pending) {
      prompt = updateDialog(pending, isBusy);
      pending = null;
      document.body.append(prompt.dialog);
      prompt.dialog.showModal();
    } else if (prompt?.dialog.isConnected && !prompt.dialog.open) {
      prompt.dialog.showModal();
    }
  };

  async function checkOnce(): Promise<void> {
    let update: Update | null = null;
    try {
      update = await check({ timeout: 5_000 });
      if (!update) return;
      if (await shouldOfferUpdate(update)) {
        pending = update;
        refresh();
        return;
      }
    } catch {
      // Startup checks are best effort.
    }
    await update?.close().catch(() => {});
  }

  void checkOnce();
  return refresh;
}
