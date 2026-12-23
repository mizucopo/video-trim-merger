/// <reference types="vite/client" />

import "./tauri-gui.css";

type Translate = (message: string) => string;
const japanese: Translate = (message) => message;

function node<K extends keyof HTMLElementTagNameMap>(tag: K, className: string, text = "") {
  const element = document.createElement(tag);
  element.className = className;
  element.textContent = text;
  return element;
}

function button(label: string, style = "") {
  const action = node("button", "gui-button " + style, label);
  action.type = "button";
  return action;
}

const icons = {
  settings: `<path d="M10 2h4l.6 2.4 2 .9 2.2-1.2 2.8 3-1.2 2.2.7 2L23 12v2l-2.3.7-.9 2 1 2-2.9 2.5-2-1.1-1.8.7L13.5 23h-3l-.6-2.2-1.8-.7-2 1.1-2.9-2.5 1-2-.9-2L1 14v-2l1.9-.7.7-2-1.2-2.2 2.8-3 2.2 1.2 2-.9Z"/>
    <circle cx="12" cy="12.5" r="3.6"/>`,
  plug: '<path d="M8 2v6m8-6v6M4 8h16M6 8v4a6 6 0 0 0 12 0V8m-6 10v4"/>',
  speaker: `<path d="M11 3 5 8H2v8h3l6 5Z"/>
    <path class="gui-waves" d="M15 8a5 5 0 0 1 0 8M18 5a9 9 0 0 1 0 14"/>
    <path class="gui-slash" d="M3 21 21 3"/>`,
  help: `<circle cx="12" cy="12" r="12" stroke="none" fill="currentColor"/>
    <path d="M12 6v7m0 4v.25" stroke="var(--gui-on-color)" stroke-width="2.5"/>`,
};

function iconButton(icon: keyof typeof icons, label: string) {
  const action = button("", icon === "help" ? "gui-help" : "gui-icon");
  action.setAttribute("aria-label", label);
  action.innerHTML = `<svg aria-hidden="true" viewBox="0 0 24 24" fill="none"
    stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
    ${icons[icon]}</svg>`;
  return action;
}

let tooltipId = 0;

function withTooltip(action: HTMLButtonElement, message: string) {
  const host = node("span", "gui-tip-host");
  const tip = node("span", "gui-tip", message);
  tip.id = "gui-tip-" + ++tooltipId;
  tip.setAttribute("role", "tooltip");
  action.setAttribute("aria-describedby", tip.id);
  host.append(action, tip);
  // Keep the tip inside the scrolling part of the dialog, including at high zoom.
  function position() {
    const body = host.closest(".gui-settings-body");
    const anchor = host.getBoundingClientRect();
    const right = body?.getBoundingClientRect().right ?? window.innerWidth;
    const bottom = body?.closest("dialog")?.getBoundingClientRect().bottom ?? window.innerHeight;
    tip.style.left = Math.min(0, right - anchor.left - tip.offsetWidth) + "px";
    tip.style.top = anchor.bottom + tip.offsetHeight > bottom ? -tip.offsetHeight + "px" : "100%";
  }
  host.addEventListener("mouseenter", position);
  action.addEventListener("focus", position);
  return host;
}

export function createHelp(message: string, label = "補足") {
  return withTooltip(iconButton("help", label), message);
}

/** Bind only the supplied preview. Muting leaves its exact volume intact. */
export function createPreviewVolume(media: HTMLMediaElement, t: Translate = japanese) {
  const element = node("div", "gui-volume");
  const mute = iconButton("speaker", t("プレビューのミュート"));
  const slider = node("input", "gui-volume-slider");
  slider.type = "range";
  slider.min = "0";
  slider.max = "100";
  slider.step = "1";
  slider.setAttribute("aria-label", t("プレビュー音量"));
  const value = node("output", "gui-volume-value");
  value.setAttribute("aria-hidden", "true");
  element.append(mute, slider, value);

  function render() {
    mute.setAttribute("aria-pressed", String(media.muted));
    mute.title = media.muted ? t("ミュートを解除") : t("ミュート");
    slider.valueAsNumber = media.muted ? 0 : Math.round(media.volume * 100);
    value.value = slider.value + "%";
    slider.setAttribute("aria-valuetext", value.value);
  }

  // Keep native activation and range adjustments out of playback shortcuts.
  mute.addEventListener("keydown", (event) => {
    if (event.key === " " || event.key === "Enter") event.stopPropagation();
  });
  slider.addEventListener("keydown", (event) => {
    if (
      event.key.startsWith("Arrow") ||
      ["Home", "End", "PageUp", "PageDown"].includes(event.key)
    ) {
      event.stopPropagation();
    }
  });
  mute.addEventListener("click", () => {
    media.muted = !media.muted;
    render();
  });
  slider.addEventListener("input", () => {
    media.volume = slider.valueAsNumber / 100;
    media.muted = false;
    render();
  });
  media.addEventListener("volumechange", render);
  render();

  function setDisabled(disabled: boolean) {
    mute.disabled = disabled;
    slider.disabled = disabled;
  }
  function dispose() {
    media.removeEventListener("volumechange", render);
    element.remove();
  }
  return { element, setDisabled, dispose };
}

type KeyOptions = {
  id: string;
  label: string;
  help?: string;
  /** Return null for success, otherwise a user-facing reason without credentials. */
  test: (key: string) => Promise<string | null>;
  translate?: Translate;
};

export function createApiKeyField({ id, label, help, test, translate: t = japanese }: KeyOptions) {
  const element = node("div", "gui-key");
  const heading = node("div", "gui-label");
  const caption = node("label", "", label);
  caption.htmlFor = id;
  heading.append(caption);
  if (help) heading.append(createHelp(help, t("補足")));

  const row = node("div", "gui-key-row");
  const input = node("input", "gui-input");
  input.id = id;
  input.type = "password";
  input.autocomplete = "off";
  const operation = t("疎通テスト");
  const plug = iconButton("plug", label + " " + operation);
  row.append(input, withTooltip(plug, operation));
  const status = node("div", "gui-note");
  status.id = id + "-status";
  status.setAttribute("role", "status");
  input.setAttribute("aria-describedby", status.id);
  element.append(heading, row, status);

  let revision = 0;
  function render(state: "empty" | "unchecked" | "pending" | "failed" | "verified", reason = "") {
    const messages = {
      empty: "",
      unchecked: t("未確認"),
      pending: t("確認中…"),
      failed: t("疎通テストに失敗しました。") + reason,
      verified: t("疎通テストに成功しました。"),
    };
    plug.disabled = state === "empty" || state === "pending";
    input.setAttribute("aria-invalid", String(state !== "empty" && state !== "verified"));
    status.dataset.state = state;
    status.textContent = messages[state];
  }

  function reset(verified = false) {
    revision++;
    render(!input.value ? "empty" : verified ? "verified" : "unchecked");
  }

  function setValue(value: string, verified = false) {
    input.value = value;
    reset(verified);
  }

  input.addEventListener("input", () => reset());
  plug.addEventListener("click", async () => {
    const key = input.value;
    const current = revision;
    render("pending");
    let reason;
    try {
      reason = await test(key);
    } catch {
      // Raw exceptions may include URLs or keys.
      reason = t("接続先とネットワークを確認してください。");
    }
    if (revision !== current || key !== input.value) return;
    if (reason === null) render("verified");
    else render("failed", reason);
  });
  reset();
  return { element, input, setValue };
}

type DialogContent = {
  title: string;
  message?: string;
};

type ConfirmOptions = DialogContent & {
  confirmLabel: string;
  cancelLabel?: string;
  danger?: boolean;
  onConfirm: () => void;
};

type GuiOptions = {
  main: HTMLElement;
  header: HTMLElement;
  settings?: HTMLElement;
  version: string;
  translate?: Translate;
};

/** Mount once per window. The application owns the workspace, settings and persistence. */
export function mountGui({ main, header, settings, version, translate: t = japanese }: GuiOptions) {
  const badge = node("div", "gui-note gui-version", "v" + version);
  const settingsButton = settings && iconButton("settings", t("設定"));
  const settingsDialog = settings && node("dialog", "gui-dialog gui-settings");
  if (settings && settingsButton && settingsDialog) {
    const bar = node("header", "gui-header");
    const close = button("×", "gui-icon gui-close");
    close.setAttribute("aria-label", t("設定を閉じる"));
    close.autofocus = true;
    bar.append(node("h1", "gui-title", t("設定")), close);
    const body = node("div", "gui-settings-body");
    body.append(settings, badge);
    settingsDialog.setAttribute("aria-label", t("設定"));
    settingsDialog.append(bar, body);
    close.addEventListener("click", () => settingsDialog.close());
    settingsButton.addEventListener("click", () => settingsDialog.showModal());
    header.append(settingsButton);
    document.body.append(settingsDialog);
  } else {
    main.append(badge);
  }

  const dialogs = new Set<HTMLDialogElement>();
  let messageId = 0;
  function showDialog(
    { title, message }: DialogContent,
    dismissLabel: string,
    execute?: HTMLButtonElement,
  ) {
    const dialog = node("dialog", execute ? "gui-dialog gui-confirm" : "gui-dialog gui-notice");
    dialog.setAttribute("aria-label", title);
    dialog.append(node("h2", "gui-heading", title));
    if (message) {
      const description = node("p", "gui-message", message);
      description.id = "gui-message-" + ++messageId;
      dialog.setAttribute("aria-describedby", description.id);
      dialog.append(description);
    }
    const actions = node("footer", "gui-actions");
    const dismiss = button(dismissLabel);
    dismiss.autofocus = true;
    dismiss.addEventListener("click", () => dialog.close());
    actions.append(dismiss);
    if (execute) actions.append(execute);
    dialog.append(actions);
    dialog.addEventListener("close", () => {
      dialogs.delete(dialog);
      dialog.remove();
    });
    dialogs.add(dialog);
    document.body.append(dialog);
    dialog.showModal();
    return dialog;
  }

  function confirm(options: ConfirmOptions) {
    const execute = button(options.confirmLabel, options.danger ? "gui-danger" : "gui-primary");
    const dialog = showDialog(options, options.cancelLabel ?? t("キャンセル"), execute);
    execute.addEventListener("click", () => {
      if (!dialog.open) return;
      dialog.close();
      options.onConfirm();
    });
    return dialog;
  }

  function notify(content: DialogContent) {
    return showDialog(content, t("OK"));
  }

  let stopAction: (() => void) | undefined;
  let stopDialog: HTMLDialogElement | undefined;
  function setStopAction(action: (() => void) | undefined) {
    stopDialog?.close();
    stopDialog = undefined;
    stopAction = action;
  }
  function confirmStop() {
    if (!stopAction || document.querySelector("dialog[open]")) return;
    stopDialog = confirm({
      title: t("処理を中止しますか？"),
      cancelLabel: t("続ける"),
      confirmLabel: t("中止する"),
      danger: true,
      onConfirm() {
        const action = stopAction;
        setStopAction(undefined);
        action?.();
      },
    });
  }

  // Native cancellation can restore focus to the workspace before the key is released.
  let escapeHeld = false;
  function releaseEscape() {
    escapeHeld = false;
  }
  function handleEscape(event: KeyboardEvent) {
    if (event.key !== "Escape") return;
    if (event.type === "keyup") {
      if (escapeHeld) event.stopImmediatePropagation();
      releaseEscape();
      return;
    }
    if (event.defaultPrevented) return;
    const modal = document.querySelector("dialog[open]");
    if (!modal && !stopAction && !(event.repeat && escapeHeld)) return;
    escapeHeld = true;
    const target = event.target instanceof Element ? event.target.closest("dialog") : null;
    // The updater handles Escape itself, including when mounted without this GUI.
    if (target?.id === "app-update-dialog") return;
    event.stopImmediatePropagation();
    if (event.isComposing || event.keyCode === 229 || event.repeat) {
      event.preventDefault();
      return;
    }
    // Native Escape can dismiss a whole group of dialogs opened without another user gesture.
    if (target && dialogs.has(target)) {
      event.preventDefault();
      target.close();
      return;
    }
    // Settings and other dialogs keep their own native cancel behavior.
    if (modal) return;
    event.preventDefault();
    confirmStop();
  }
  window.addEventListener("keydown", handleEscape, true);
  window.addEventListener("keyup", handleEscape, true);
  window.addEventListener("blur", releaseEscape);

  function dispose() {
    window.removeEventListener("keydown", handleEscape, true);
    window.removeEventListener("keyup", handleEscape, true);
    window.removeEventListener("blur", releaseEscape);
    for (const dialog of dialogs) {
      dialog.close();
      dialog.remove();
    }
    dialogs.clear();
    settingsButton?.remove();
    settingsDialog?.remove();
    badge.remove();
  }
  return {
    settingsButton,
    settingsDialog,
    version,
    versionBadge: badge,
    confirm,
    notify,
    setStopAction,
    confirmStop,
    dispose,
  };
}
