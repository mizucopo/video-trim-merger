import { mockIPC } from "@tauri-apps/api/mocks";
import { startUpdater } from "../lib/updater.js";
import { createApiKeyField, createPreviewVolume, mountGui } from "../lib/tauri-gui.js";

const options = new URLSearchParams(location.search);
const settings = document.querySelector<HTMLElement>("#settings")!;
const showPercent = document.querySelector<HTMLInputElement>("#show-percent")!;
const error = document.querySelector<HTMLElement>("#error")!;
const start = document.querySelector<HTMLButtonElement>("#start")!;
const stop = document.querySelector<HTMLButtonElement>("#stop")!;
const state = document.querySelector<HTMLElement>("#state")!;
const progress = document.querySelector("progress")!;
const percent = document.querySelector<HTMLElement>("#percent")!;

if (options.has("preview")) {
  const preview = document.querySelector<HTMLTemplateElement>("#preview")!.content;
  const file = preview.querySelector<HTMLInputElement>('input[type="file"]')!;
  const video = preview.querySelector("video")!;
  const play = preview.querySelector<HTMLButtonElement>("#play")!;
  const seek = preview.querySelector<HTMLInputElement>("#seek")!;
  const time = preview.querySelector<HTMLElement>("#time")!;
  const speed = preview.querySelector("select")!;
  const volume = createPreviewVolume(video);
  preview.querySelector(".transport")!.append(volume.element);
  document.querySelector("main")!.append(preview);

  for (const rate of [0.25, 0.5, 0.75, 1, 1.25, 1.5, 1.75, 2, 3, 4]) {
    const label = Number.isInteger(rate) ? rate.toFixed(1) : String(rate);
    speed.add(new Option(label + "×", String(rate)));
  }
  speed.value = "1";
  speed.addEventListener("change", () => {
    // Loading another source resets playbackRate to defaultPlaybackRate.
    video.defaultPlaybackRate = Number(speed.value);
    video.playbackRate = video.defaultPlaybackRate;
  });

  function updateControls() {
    const disabled = !Number.isFinite(video.duration) || !!video.error;
    play.disabled = seek.disabled = speed.disabled = disabled;
    volume.setDisabled(disabled);
    seek.max = disabled ? "0" : String(video.duration);
    seek.valueAsNumber = video.currentTime;
    play.textContent = video.paused ? "再生" : "一時停止";
    time.textContent = video.error
      ? "動画を再生できません"
      : formatTime(video.currentTime) + " / " + formatTime(Number(seek.max));
  }

  function formatTime(seconds: number) {
    return Math.floor(seconds / 60) + ":" + String(Math.floor(seconds % 60)).padStart(2, "0");
  }

  let previewUrl: URL | undefined;
  file.addEventListener("change", () => {
    const selected = file.files?.[0];
    const url = selected ? new URL(URL.createObjectURL(selected)) : undefined;
    if (previewUrl) URL.revokeObjectURL(previewUrl.href);
    previewUrl = url?.protocol === "blob:" ? url : undefined;
    if (previewUrl) video.src = previewUrl.href;
    else video.removeAttribute("src");
    video.load();
    updateControls();
  });
  play.addEventListener("click", () => {
    if (video.paused) void video.play().catch(updateControls);
    else video.pause();
  });
  seek.addEventListener("input", () => {
    video.currentTime = seek.valueAsNumber;
  });
  for (const event of ["loadedmetadata", "timeupdate", "play", "pause", "error"]) {
    video.addEventListener(event, updateControls);
  }
  updateControls();
}

const key = createApiKeyField({
  id: "demo-key",
  label: "API キー（テスト用）",
  help: "見本用の demo で成功します。実際のキーは入力しないでください。",
  async test(value) {
    await new Promise((resolve) => setTimeout(resolve, 1500));
    return value === "demo" ? null : "テスト用のキーが一致しません。";
  },
});
document.querySelector("#service")!.append(key.element);

// Extra controls for testing scrolling and keyboard navigation only.
if (options.has("long-settings")) {
  for (const [title, ...preferences] of [
    ["入力ファイル", "サブフォルダーも検索", "重複を除外"],
    ["音声の調整", "音量を揃える", "前後の無音を削除"],
    ["タグ", "タイトルを引き継ぐ", "カバー画像を保持"],
    ["出力先", "元のフォルダー構成を維持", "同名ファイルに連番を付ける"],
    ["完了通知", "通知音を鳴らす", "出力フォルダーを開く"],
    ["履歴", "変換履歴を残す", "エラーの詳細を記録"],
  ] as const) {
    const section = document.createElement("section");
    section.className = "gui-section";
    const heading = document.createElement("h2");
    heading.className = "gui-heading";
    heading.textContent = title;
    section.append(heading);
    for (const text of preferences) {
      const label = document.createElement("label");
      label.className = "gui-label preference";
      const checkbox = document.createElement("input");
      checkbox.type = "checkbox";
      label.append(text, checkbox);
      section.append(label);
    }
    settings.append(section);
  }
}

settings.remove();
const gui = mountGui({
  main: document.querySelector("main")!,
  header: document.querySelector("header")!,
  version: "1.2.3",
  ...(options.has("no-settings") ? {} : { settings }),
});

// Exercise the real updater without a network request, a saved skip or a file dialog.
mockIPC((command) => {
  if (command !== "check_update") return null;
  switch (options.get("update")) {
    case "available":
      return { rid: 1, currentVersion: gui.version, version: "1.3.0", skipped: true };
    case "error":
      throw new Error("Offline");
    default:
      return null;
  }
});
const refreshUpdater = startUpdater(
  () => !stop.hidden || !!document.querySelector(".gui-confirm[open], .gui-notice[open]"),
  { gui },
);
// Dialog close events do not bubble.
document.addEventListener("close", refreshUpdater, true);

const about = settings.querySelector<HTMLButtonElement>("#about")!;
about.addEventListener("click", () => {
  // WebKit does not focus buttons on pointer clicks. Restore focus here on dismissal.
  about.focus();
  gui.notify({
    title: "音声変換の見本",
    message: "変換と疎通テストは模擬動作です。ファイルの書き出しや外部通信は行いません。",
  });
});

function showProgress() {
  percent.textContent = showPercent.checked ? progress.value + "%" : "";
}

// Only the non-secret display preference persists. The mock key stays in memory.
const preference = "tauri-gui-example.show-percent";
try {
  showPercent.checked = localStorage.getItem(preference) === "true";
} catch {
  error.hidden = false;
  error.textContent = "ブラウザの保存領域から設定を読み込めませんでした。";
}
showProgress();
showPercent.addEventListener("change", () => {
  showProgress();
  try {
    localStorage.setItem(preference, String(showPercent.checked));
    error.hidden = true;
  } catch {
    error.hidden = false;
    error.textContent = "ブラウザの保存領域に設定を保存できませんでした。";
  }
});

function startConversion() {
  progress.value = 0;
  showProgress();
  state.textContent = "変換中";
  start.hidden = true;
  stop.hidden = false;
  stop.focus();
  refreshUpdater();

  const timer = setInterval(() => {
    progress.value++;
    showProgress();
    if (progress.value === progress.max) finish("変換が完了しました");
  }, 600);

  function finish(message: string) {
    clearInterval(timer);
    gui.setStopAction(undefined);
    state.textContent = message;
    stop.hidden = true;
    start.hidden = false;
    if (!gui.settingsDialog?.open) start.focus();
    refreshUpdater();
  }
  gui.setStopAction(() => finish("変換を中止しました"));
}

start.addEventListener("click", () => {
  const language = options.get("confirm");
  if (language !== "ja" && language !== "en") return startConversion();

  const labels =
    language === "ja"
      ? { title: "変換を開始しますか？", cancelLabel: "いいえ", confirmLabel: "はい" }
      : { title: "Start conversion?", cancelLabel: "No", confirmLabel: "Yes" };
  const dialog = gui.confirm({ ...labels, onConfirm: startConversion });
  dialog.lang = language;
});
stop.addEventListener("click", gui.confirmStop);
