/// <reference types="vite/client" />

import "./update-dialog.css";

export type UpdateDialogOptions = {
  appName?: string;
  macosLaunchApproval?: boolean;
  getLocale?: () => string;
  translate?: (message: string) => string;
  formatError?: (error: unknown) => string;
};

type UpdateDialog = UpdateDialogOptions & {
  currentVersion: string;
  version: string;
  isBusy: () => boolean;
  onDismiss?: () => void;
  onSkip: () => Promise<void>;
  primaryLabel?: string;
  onPrimary: (action: {
    progress: (message: string) => void;
    interrupted: () => boolean;
  }) => Promise<"dismiss" | "closeOnly" | "restarting" | void>;
};

// Keep the view independent of the plugin and of each application's update commands.
export function createUpdateDialog(options: UpdateDialog): () => void {
  const dialog = document.createElement("dialog");
  dialog.id = "app-update-dialog";
  dialog.setAttribute("aria-labelledby", "tauri-updater-title");
  dialog.innerHTML = `
    <header>
      <p></p>
      <button type="button">×</button>
    </header>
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
      <button type="button" class="app-update-skip"></button>
      <div>
        <button type="button" autofocus></button>
        <button type="button" class="app-update-primary"></button>
      </div>
    </footer>`;

  const close = dialog.querySelector<HTMLButtonElement>("header button")!;
  const later = dialog.querySelector<HTMLButtonElement>("[autofocus]")!;
  const skip = dialog.querySelector<HTMLButtonElement>(".app-update-skip")!;
  const primary = dialog.querySelector<HTMLButtonElement>(".app-update-primary")!;
  const notice = dialog.querySelector<HTMLElement>("[role=note]")!;
  const status = dialog.querySelector<HTMLElement>("[role=status]")!;
  dialog.querySelector("dl div:first-child dd")!.textContent = options.currentVersion;
  dialog.querySelector("dl div:last-child dd")!.textContent = options.version;

  const t = options.translate ?? ((message: string) => message);
  const needsApproval = options.macosLaunchApproval ?? navigator.platform.startsWith("Mac");
  let feedback = () => "";
  let processing = false;
  let interrupted = false;
  let dismissed = false;

  function render(locale: string): void {
    dialog.lang = locale;
    dialog.querySelector("header p")!.textContent = t("アップデート");
    close.setAttribute("aria-label", t("閉じる"));
    dialog.querySelector("h2")!.textContent = t("新しいバージョンがあります");
    dialog.querySelector("dl div:first-child dt")!.textContent = t("現在のバージョン");
    dialog.querySelector("dl div:last-child dt")!.textContent = t("新しいバージョン");
    skip.textContent = t("このバージョンはスキップ");
    later.textContent = t("あとで");
    primary.textContent = t(options.primaryLabel ?? "更新して再起動");
    if (needsApproval) {
      notice.textContent = t(
        "更新後に macOS が起動を止めた場合は、配布元を確認してから {appName} の起動を許可してください。",
      ).replace("{appName}", () => options.appName ?? document.title);
    }
    renderFeedback();
  }

  function renderFeedback(): void {
    notice.hidden = !needsApproval || status.dataset.error === "true";
    status.textContent = feedback();
  }

  function showFeedback(message: () => string, error = false): void {
    feedback = message;
    status.dataset.error = String(error);
    renderFeedback();
  }

  function dismiss(): void {
    dismissed = true;
    dialog.close();
    dialog.remove();
    options.onDismiss?.();
  }

  function defer(): void {
    if (dialog.open && !processing) dismiss();
  }

  dialog.addEventListener("cancel", (event) => {
    event.preventDefault();
    defer();
  });
  close.addEventListener("click", defer);
  later.addEventListener("click", defer);

  async function run(action: HTMLButtonElement): Promise<void> {
    if (!dialog.open || action.disabled || options.isBusy()) return;
    processing = true;
    interrupted = false;
    for (const button of dialog.querySelectorAll("button")) button.disabled = true;
    showFeedback(() => "");
    try {
      if (action === skip) {
        await options.onSkip();
        dismiss();
        return;
      }
      const result = await options.onPrimary({
        progress: (message) => showFeedback(() => t(message)),
        interrupted: () => interrupted || options.isBusy(),
      });
      if (result === "dismiss") {
        dismiss();
        return;
      }
      if (result === "restarting") return;
      if (result === "closeOnly") {
        processing = false;
        later.disabled = false;
        close.disabled = false;
        later.focus();
        return;
      }
    } catch (error) {
      showFeedback(() => {
        if (action === skip) return t("スキップするバージョンを保存できませんでした。");
        if (options.formatError) return options.formatError(error);
        return typeof error === "string" ? error : t("アップデートを適用できませんでした。");
      }, true);
    }
    processing = false;
    for (const button of dialog.querySelectorAll("button")) button.disabled = false;
    if (dialog.open) action.focus();
  }

  skip.addEventListener("click", () => void run(skip));
  primary.addEventListener("click", () => void run(primary));

  function refresh(): void {
    if (dismissed) return;
    if (options.isBusy()) {
      interrupted = true;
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
