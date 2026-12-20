/// <reference types="vite/client" />

import "./update-dialog.css";

export type UpdateDialogOptions = {
  getLocale?: () => string;
  translate?: (message: string) => string;
  formatError?: (error: unknown) => string;
};

type UpdateDialog = UpdateDialogOptions & {
  currentVersion: string;
  version: string;
  isBusy: () => boolean;
  onDismiss: () => void;
  onSkip: () => Promise<void>;
  onDownload: () => Promise<string | null>;
};

export function createUpdateDialog(options: UpdateDialog): () => void {
  const dialog = document.createElement("dialog");
  dialog.id = "app-update-dialog";
  dialog.setAttribute("aria-labelledby", "tauri-updater-title");
  dialog.innerHTML = `
    <header></header>
    <section>
      <h2 id="tauri-updater-title"></h2>
      <dl>
        <div><dt></dt><dd></dd></div>
        <div><dt></dt><dd></dd></div>
      </dl>
      <p role="note" hidden></p>
      <p role="status"></p>
    </section>
    <footer>
      <button type="button" autofocus></button>
      <div>
        <button type="button" class="app-update-skip"></button>
        <button type="button" class="app-update-primary"></button>
      </div>
    </footer>`;

  const later = dialog.querySelector<HTMLButtonElement>("[autofocus]")!;
  const skip = dialog.querySelector<HTMLButtonElement>(".app-update-skip")!;
  const primary = dialog.querySelector<HTMLButtonElement>(".app-update-primary")!;
  const notice = dialog.querySelector<HTMLElement>("[role=note]")!;
  const status = dialog.querySelector<HTMLElement>("[role=status]")!;
  dialog.querySelector("dl div:first-child dd")!.textContent = options.currentVersion;
  dialog.querySelector("dl div:last-child dd")!.textContent = options.version;

  const t = options.translate ?? ((message: string) => message);
  let feedback = () => "";
  let state: "idle" | "skipping" | "downloading" | "saved" | "dismissed" = "idle";

  function render(locale: string): void {
    dialog.lang = locale;
    dialog.querySelector("header")!.textContent = t("アップデート");
    dialog.querySelector("h2")!.textContent = t("新しいバージョンがあります");
    dialog.querySelector("dl div:first-child dt")!.textContent = t("現在のバージョン");
    dialog.querySelector("dl div:last-child dt")!.textContent = t("新しいバージョン");
    skip.textContent = t("このバージョンはスキップ");
    later.textContent = t(
      state === "downloading" ? "キャンセル" : state === "saved" ? "閉じる" : "あとで",
    );
    primary.textContent = t("ダウンロード");
    primary.disabled = skip.disabled = state !== "idle";
    later.disabled = state === "skipping";
    notice.hidden = false;
    notice.textContent = t(
      "保存先とファイル名を選べます。展開とインストールは手動で行ってください。",
    );
    status.textContent = feedback();
  }

  function dismiss(): void {
    state = "dismissed";
    dialog.close();
    dialog.remove();
    options.onDismiss();
  }

  function defer(): void {
    if (dialog.open && state !== "skipping") dismiss();
  }

  // Blurring a button or disabling all actions can leave Escape targeting the body.
  dialog.addEventListener("focusout", (event) => {
    if (dialog.open && !event.relatedTarget && document.hasFocus()) {
      dialog.focus({ preventScroll: true });
    }
  });
  // Native Escape can send non-cancelable cancel events to multiple startup dialogs.
  dialog.addEventListener("keydown", (event) => {
    if (event.key !== "Escape" || event.defaultPrevented) return;
    event.stopPropagation();
    event.preventDefault();
    if (!event.isComposing && event.keyCode !== 229 && !event.repeat) defer();
  });
  dialog.addEventListener("cancel", (event) => {
    event.preventDefault();
    defer();
  });
  later.addEventListener("click", defer);

  async function run(action: HTMLButtonElement): Promise<void> {
    if (!dialog.open || action.disabled || options.isBusy()) return;
    state = action === skip ? "skipping" : "downloading";
    feedback = action === skip ? () => "" : () => t("ダウンロード中…");
    status.dataset.error = "false";
    render(dialog.lang);
    try {
      if (action === skip) {
        await options.onSkip();
        dismiss();
        return;
      }
      later.focus();
      const path = await options.onDownload();
      if (!dialog.isConnected) return;
      if (path === null) {
        state = "idle";
        feedback = () => "";
      } else {
        state = "saved";
        feedback = () => t("ZIP を保存しました。{path}").replace("{path}", () => path);
      }
    } catch (error) {
      if (!dialog.isConnected) return;
      state = "idle";
      status.dataset.error = "true";
      feedback = () => {
        if (action === skip) return t("スキップするバージョンを保存できませんでした。");
        if (options.formatError) return options.formatError(error);
        return t(typeof error === "string" ? error : "ダウンロードできませんでした。");
      };
    }
    render(dialog.lang);
    if (dialog.open) (state === "saved" ? later : action).focus();
  }

  skip.addEventListener("click", () => void run(skip));
  primary.addEventListener("click", () => void run(primary));

  function refresh(): void {
    if (state === "dismissed") return;
    if (options.isBusy()) {
      if (dialog.open) dialog.close();
      return;
    }
    const locale = options.getLocale?.() ?? "ja";
    if (!dialog.open || dialog.lang !== locale) render(locale);
    if (!dialog.isConnected) document.body.append(dialog);
    if (!dialog.open) dialog.showModal();
  }

  refresh();
  return refresh;
}
