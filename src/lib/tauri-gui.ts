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

  const confirmation = node("dialog", "gui-dialog gui-confirm");
  const question = t("処理を中止しますか？");
  confirmation.setAttribute("aria-label", question);
  const actions = node("div", "gui-actions");
  const resume = button(t("続ける"));
  resume.autofocus = true;
  const stop = button(t("中止する"), "gui-danger");
  actions.append(resume, stop);
  confirmation.append(node("h2", "gui-heading", question), actions);
  document.body.append(confirmation);

  let stopAction: (() => void) | undefined;
  function setStopAction(action: (() => void) | undefined) {
    if (confirmation.open) confirmation.close();
    stopAction = action;
  }
  function confirmStop() {
    if (stopAction && !document.querySelector("dialog[open]")) confirmation.showModal();
  }
  resume.addEventListener("click", () => confirmation.close());
  stop.addEventListener("click", () => {
    const action = stopAction;
    setStopAction(undefined);
    action?.();
  });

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
    event.stopImmediatePropagation();
    if (event.isComposing || event.keyCode === 229 || event.repeat) {
      event.preventDefault();
      return;
    }
    // Leave the native cancel event to the topmost dialog, including the updater.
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
    confirmation.remove();
    settingsButton?.remove();
    settingsDialog?.remove();
    badge.remove();
  }
  return { settingsButton, settingsDialog, setStopAction, confirmStop, dispose };
}
