import { getVersion } from "@tauri-apps/api/app";
import { Channel, convertFileSrc, invoke } from "@tauri-apps/api/core";
import { getCurrentWebview, type DragDropEvent } from "@tauri-apps/api/webview";
import { createPreviewVolume, mountGui } from "./lib/tauri-gui.js";
import { mountMediaToolSettings, type ToolPaths } from "./lib/media-tool-settings";
import { createOrderTooltip } from "./lib/order-tooltip";
import { startUpdater } from "./lib/updater.js";
import {
  addRange,
  formatTime,
  moveClip,
  resizeRange,
  type Clip,
  type Exclusion,
  type Range,
} from "./lib/edits";

type LibraryUpdate = { clips: Clip[]; warnings: string[] };
type Folder = LibraryUpdate & { root: string };
type ScannedClip = { id: number; ranges: Range[]; unscanned?: Range[]; error?: string | null };
type Scan = { clips: ScannedClip[] };
type ScanProgress = {
  stage: "scan";
  index: number;
  count: number;
  name: string;
  processed: number | null;
  duration: number;
  scanned: number | null;
  total: number;
};
type Reencode = {
  kind: "partial" | "full" | "exclude";
  reason: string;
  changes: string[];
  excludedRanges: number;
  silencedRanges: number;
  unverifiedAudioSources: number[];
};
type GpuMode = "enabled" | "off" | "checking" | "unavailable";
type GpuStatus = { available: boolean };
type ExportMode = "copy" | "partial" | "full" | "exclude";
type ExportPlan = { reencode: Reencode | null };
type SavedExport = {
  path: string;
  videoProcessing: string;
  record: string;
  sources: string[];
  postExportActions: boolean;
};
type ExportResult = SavedExport | { retry: Reencode } | { verificationFailure: string };
type FileFailure = { name: string; reason: string };
type DropResult = { clips: Clip[]; failures: FileFailure[] };
type TrashResult = { movedIds: number[]; failures: FileFailure[] };
type TimedProgress = { processed: number | null; duration: number };
type ProgressUpdate =
  | ScanProgress
  | { stage: "select_destination" | "verify" | "save" }
  | { stage: "step"; label: string; detail: string }
  | ({ stage: "timed"; label: string; detail: string } & TimedProgress)
  | {
      stage: "counted";
      label: string;
      detail: string;
      completed: number;
      total: number;
      unit: string;
    }
  | { stage: "gpu_unavailable"; reason: string; retry: boolean }
  | ({ stage: "concat" | "encode"; detail?: string } & TimedProgress);
type Operation = {
  id: string;
  command: string;
  name: string;
  phase: "starting" | "running" | "cancelling" | "finalizing" | "finished";
};
type CancelResult = "cancelling" | "finalizing" | "finished";
type DraggedRange = {
  index: number;
  edge: "start" | "end";
  pointerId: number;
  grabOffset: number;
};

const unappliedExclusionsMessage =
  "除外区間に未適用の変更があります。『除外区間を適用』を押してから保存してください";

function element<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  id: string,
): HTMLElementTagNameMap[K] {
  const node = document.querySelector<HTMLElementTagNameMap[K]>(`${tag}#${id}`);
  if (!node) throw new Error(`Missing ${tag}#${id}`);
  return node;
}

const ui = {
  chooseFolder: element("button", "choose-folder"),
  refreshFolder: element("button", "refresh-folder"),
  settingsUseGpu: element("input", "settings-use-gpu"),
  settingsSkipReencode: element("input", "settings-skip-reencode-confirmation"),
  settingsCompletionSound: element("input", "settings-completion-sound"),
  folderGuide: element("p", "folder-guide"),
  folderInfo: element("div", "folder-info"),
  folderPath: element("strong", "folder-path"),
  libraryBody: element("div", "library-body"),
  dropHint: element("p", "drop-hint"),
  libraryEmpty: element("p", "library-empty"),
  clips: element("ul", "clips"),
  scan: element("button", "scan-caps"),
  previewName: element("span", "preview-name"),
  player: element("video", "player"),
  previewEmpty: element("p", "preview-empty"),
  play: element("button", "play"),
  position: element("output", "position"),
  seek: element("input", "seek"),
  duration: element("output", "duration"),
  speed: element("select", "speed"),
  editorNote: element("span", "editor-note"),
  timelineZoom: element("input", "timeline-zoom"),
  timelineFit: element("button", "timeline-fit"),
  timelineScroll: element("div", "timeline-scroll"),
  timelineTrack: element("div", "timeline-track"),
  ruler: element("div", "ruler"),
  timeline: element("div", "timeline"),
  frames: element("div", "frames"),
  ranges: element("div", "ranges"),
  rangePicker: element("select", "range-picker"),
  playhead: element("div", "playhead"),
  rangeControls: element("div", "range-controls"),
  rangeKind: element("span", "range-kind"),
  rangeStart: element("input", "range-start"),
  rangeEnd: element("input", "range-end"),
  rangeReason: element("input", "range-reason"),
  removeRange: element("button", "remove-range"),
  addRange: element("button", "add-range"),
  apply: element("button", "apply-edits"),
  reorderHint: element("span", "reorder-hint"),
  orderEmpty: element("p", "order-empty"),
  order: element("ol", "order"),
  applyState: element("span", "apply-state"),
  export: element("button", "export"),
  exportHint: element("p", "export-hint"),
  status: element("p", "status"),
  progress: element("div", "task-progress"),
  progressLabel: element("span", "progress-label"),
  progressPercent: element("span", "progress-percent"),
  progressBar: element("progress", "progress-bar"),
  progressDetail: element("p", "progress-detail"),
  result: element("dialog", "result-dialog"),
  resultPath: element("p", "result-path"),
  resultVideoProcessing: element("p", "result-video-processing"),
  record: element("pre", "record"),
  resultSources: element("div", "result-sources"),
  resultTrashPrompt: element("p", "result-trash-prompt"),
  resultCount: element("p", "result-count"),
  resultFiles: element("ul", "result-files"),
  resultTrashReport: element("div", "result-trash-report"),
  resultTrashSummary: element("p", "result-trash-summary"),
  resultTrashFailures: element("ul", "result-trash-failures"),
  resultError: element("p", "result-error"),
  keepSources: element("button", "keep-sources"),
  openResult: element("button", "open-result"),
  trashSources: element("button", "trash-sources"),
};

const volume = createPreviewVolume(ui.player);
const orderTip = createOrderTooltip(element("span", "order-tip"));
element("div", "transport").append(volume.element);
const settings = element("section", "settings");
const appVersion = await getVersion().catch(() => null);
const gui = mountGui({
  main: element("main", "main"),
  header: element("header", "header"),
  settings,
  version: appVersion ?? "—",
  translate(message) {
    if (message === "処理を中止しますか？" && activeOperation)
      return `${activeOperation.name}を中止しますか？`;
    return message;
  },
});
settings.hidden = false;
window.addEventListener(
  "pagehide",
  (event) => {
    if (event.persisted) return;
    clearTimeout(gpuTimer);
    gui.dispose();
    volume.dispose();
    orderTip.hide();
  },
  { once: true },
);

let folder: string | null = null;
let clips = new Map<number, Clip>();
let order: number[] = [];
let manuallyOrdered = false;
let exportedEdits: string | null = null;
let activeId: number | null = null;
let activeRange = -1;
let draggingFiles = false;
let draggedRange: DraggedRange | null = null;
const exclusions = new Map<number, Exclusion[]>();
const unappliedExclusions = new Set<number>();
let appliedDuration: number | null = null;
let busy = false;
let activeOperation: Operation | null = null;
let folderVersion = 0;
let previewVersion = 0;
let proxy = false;
let wantedTime = 0;
let resumePlayer = false;
let mediaReady = false;
let frameRefresh: number | undefined;
let thumbnailLoading = false;
const thumbnails = new Map<string, string | null>();
const thumbnailQueue = new Map<string, { id: number; time: number }>();

function activeClip(): Clip | undefined {
  return activeId === null ? undefined : clips.get(activeId);
}

function rangesFor(id: number): Exclusion[] {
  return exclusions.get(id) ?? [];
}

function activeExclusions(): Exclusion[] {
  return activeId !== null && order.includes(activeId) ? rangesFor(activeId) : [];
}

function selectedClips(): Clip[] {
  return order.flatMap((id) => clips.get(id) ?? []);
}

function selectedEdits(): { id: number; exclusions: Exclusion[] }[] {
  return order.map((id) => ({ id, exclusions: rangesFor(id) }));
}

function hasUnsavedEdits(): boolean {
  // Unchecking a clip does not discard its exclusions or include them in the export.
  if (unappliedExclusions.size || [...exclusions.keys()].some((id) => !order.includes(id)))
    return true;
  return order.length > 0 && JSON.stringify(selectedEdits()) !== exportedEdits;
}

function hasUnappliedExclusions(): boolean {
  return order.some((id) => unappliedExclusions.has(id));
}

function needsExclusionToSave(): boolean {
  const [id] = order;
  return id !== undefined && order.length === 1 && rangesFor(id).length === 0;
}

function status(message = "", error = false): void {
  ui.status.textContent = message;
  ui.status.hidden = message === "";
  ui.status.classList.toggle("error", error);
}

function showProgress(label: string, percentage: number | null = null, detail = ""): void {
  if (ui.progressLabel.textContent !== label) ui.progressLabel.textContent = label;
  ui.progressPercent.textContent = percentage === null ? "" : `${percentage}%`;
  if (percentage === null) ui.progressBar.removeAttribute("value");
  else ui.progressBar.value = percentage;
  ui.progressDetail.textContent = detail;
  ui.progressDetail.hidden = detail === "";
  ui.progress.hidden = false;
}

function measuredPercent(processed: number | null, duration: number): number | null {
  if (
    processed === null ||
    !Number.isFinite(processed) ||
    !Number.isFinite(duration) ||
    duration <= 0
  )
    return null;
  return Math.min(99, Math.max(0, Math.floor((processed / duration) * 100)));
}

function progressTime(processed: number | null, duration: number): string {
  if (!Number.isFinite(duration) || duration <= 0) return "";
  const total = formatTime(duration, true);
  if (processed === null || !Number.isFinite(processed)) return `全${total}`;
  return `${formatTime(Math.min(processed, duration), true)} / ${total}`;
}

function selectedVideosDetail(): string {
  return order.length === 1 ? (selectedClips()[0]?.name ?? "") : `選択した${order.length}本`;
}

function showFinalizing(operation: Operation): void {
  operation.phase = "finalizing";
  gui.setStopAction(undefined);
  ui.progress.hidden = true;
  status("出力を確定中…");
}

function isRefresh(command: string): boolean {
  return command === "refresh_folder" || command === "refresh_after_export";
}

async function invokeWithProgress<Result>(
  command: string,
  name: string,
  args: Record<string, unknown>,
): Promise<Result> {
  const operation: Operation = {
    id: crypto.getRandomValues(new Uint32Array(2)).join("-"),
    command,
    name,
    phase: "starting",
  };
  activeOperation = operation;
  const update = progressHandler(isRefresh(command) ? "" : selectedVideosDetail());
  const progress = new Channel<ProgressUpdate>((value) => {
    // The native picker runs before the backend registers a cancellable operation.
    if (value.stage === "select_destination") {
      ui.progress.hidden = true;
      status("保存先の確認待ちです。");
      return;
    }
    const starting = operation.phase === "starting";
    if (starting) {
      if (command === "prepare_export") status();
      operation.phase = "running";
      gui.setStopAction(cancelOperation);
    }
    if (value.stage === "save") showFinalizing(operation);
    else if (operation.phase === "running") {
      update(value);
      // The initiating button is disabled. Give the stop dialog a focus target to return to.
      if (starting) ui.progressBar.focus({ preventScroll: true });
    }
  });
  try {
    return await invoke<Result>(command, {
      ...args,
      // The native pending export keeps the pair used for its assessment.
      ...(command === "export_video" ? {} : { tools: toolPaths }),
      operationId: operation.id,
      ...(isRefresh(command) ? {} : { playSound: ui.settingsCompletionSound.checked }),
      progress,
    });
  } finally {
    progress.onmessage = () => {};
    activeOperation = null;
    gui.setStopAction(undefined);
    status();
  }
}

async function cancelOperation(): Promise<void> {
  const operation = activeOperation;
  if (operation?.phase !== "running") return;
  operation.phase = "cancelling";
  ui.progress.hidden = true;
  status("中止中…");
  try {
    const result = await invoke<CancelResult>("cancel_operation", { operationId: operation.id });
    if (activeOperation !== operation || operation.phase !== "cancelling") return;
    if (result === "finalizing") showFinalizing(operation);
    else if (result === "finished") {
      operation.phase = "finished";
      ui.progress.hidden = false;
      status();
    }
  } catch (error) {
    if (activeOperation !== operation || operation.phase !== "cancelling") return;
    operation.phase = "running";
    gui.setStopAction(cancelOperation);
    ui.progress.hidden = false;
    ui.progressBar.focus({ preventScroll: true });
    if (isRefresh(operation.command)) {
      status();
      refreshError("中止を要求できませんでした", error);
    } else status(`中止を要求できませんでした。\n${String(error)}`, true);
  }
}

function setBusy(value: boolean): void {
  busy = value;
  if (busy) ui.dropHint.hidden = true;
  renderButtons();
  if (!busy) void queueThumbnail();
}

async function run(message: string, operation: () => Promise<void>): Promise<void> {
  if (busy) return;
  ui.progress.hidden = true;
  if (message) status(message);
  setBusy(true);
  try {
    await operation();
  } catch (error) {
    ui.progress.hidden = true;
    if (error === "operation_cancelled") status("中止しました。");
    else status(String(error), true);
  } finally {
    setBusy(false);
  }
}

function clearAppliedDuration(): void {
  appliedDuration = null;
  if (!busy) renderButtons();
}

function markExclusionsEdited(id: number): void {
  unappliedExclusions.add(id);
  clearAppliedDuration();
}

function renderButtons(): void {
  refreshUpdater();
  const selected = activeId !== null && order.includes(activeId);
  const scanTarget = order.length === 0 ? "動画" : `${order.length}本`;
  const needsExclusion = needsExclusionToSave();
  const unapplied = hasUnappliedExclusions();
  const hasExclusions = order.some((id) => rangesFor(id).length > 0);
  ui.chooseFolder.disabled = busy;
  ui.refreshFolder.disabled = busy || !folder;
  ui.scan.disabled = busy || order.length === 0;
  ui.scan.textContent = `選択した${scanTarget}から不要な区間を探す`;
  ui.addRange.disabled = busy || !selected;
  ui.apply.disabled = busy || order.length === 0;
  renderSettings();
  ui.export.disabled = busy || order.length === 0 || needsExclusion;
  let exportHint = "";
  if (needsExclusion) exportHint = "動画を1本だけ保存するには、除外区間を設定してください";
  else if (order.length > 1 && !unapplied && !hasExclusions)
    exportHint = "選んだ動画はスキャンせずに結合・保存できます。";
  ui.exportHint.textContent = exportHint;
  ui.exportHint.hidden = busy || !exportHint;
  if (!ui.exportHint.hidden) ui.export.setAttribute("aria-describedby", ui.exportHint.id);
  else ui.export.removeAttribute("aria-describedby");
  if ((!unapplied || needsExclusion) && ui.status.textContent === unappliedExclusionsMessage)
    status();
  ui.rangeStart.disabled = busy;
  ui.rangeEnd.disabled = busy;
  ui.rangePicker.disabled = busy;
  ui.rangeReason.disabled = busy;
  ui.removeRange.disabled = busy;
  ui.timelineZoom.disabled = busy || !selected || maxTimelineScale() === 1;
  ui.timelineFit.disabled = ui.timelineZoom.disabled || ui.timelineZoom.valueAsNumber === 0;
  for (const checkbox of ui.clips.querySelectorAll("input")) checkbox.disabled = busy;
  const applied = !unapplied && (appliedDuration !== null || hasExclusions);
  if (unapplied) ui.applyState.textContent = "除外未適用";
  else if (appliedDuration !== null)
    ui.applyState.textContent = `除外適用済み · ${formatTime(appliedDuration, true)}`;
  else ui.applyState.textContent = applied ? "除外適用済み" : "除外区間なし";
  ui.applyState.classList.toggle("applied", applied);
}

const thumbnailObserver = new IntersectionObserver((entries) => {
  for (const entry of entries) {
    if (!entry.isIntersecting || !(entry.target instanceof HTMLImageElement)) continue;
    const key = entry.target.dataset.thumbnail;
    if (key !== undefined && !thumbnails.has(key)) {
      thumbnailQueue.set(key, {
        id: Number(entry.target.dataset.clip),
        time: Number(entry.target.dataset.time),
      });
    }
    thumbnailObserver.unobserve(entry.target);
  }
  void queueThumbnail();
});

async function queueThumbnail(): Promise<void> {
  if (busy || thumbnailLoading || gui.settingsDialog?.open) return;
  const entry = thumbnailQueue.entries().next().value;
  if (!entry) return;
  const [key, request] = entry;
  thumbnailQueue.delete(key);
  if (!document.querySelector(`img[data-thumbnail="${key}"]`)) {
    void queueThumbnail();
    return;
  }
  const version = folderVersion;
  const tools = toolPaths;
  thumbnailLoading = true;
  let image: string | null = null;
  try {
    image = convertFileSrc(await invoke<string>("thumbnail", { ...request, tools }));
  } catch {
    // A thumbnail failure does not prevent editing or exporting the clip.
  } finally {
    if (version === folderVersion) {
      if (!image && tools.ffmpeg !== toolPaths.ffmpeg) thumbnailQueue.set(key, request);
      else thumbnails.set(key, image);
      if (image) {
        for (const target of document.querySelectorAll<HTMLImageElement>(
          `img[data-thumbnail="${key}"]`,
        ))
          target.src = image;
      }
    }
    thumbnailLoading = false;
    void queueThumbnail();
  }
}

function thumbnail(clip: Clip, time = Math.min(clip.duration / 3, 1)): HTMLImageElement {
  const image = document.createElement("img");
  const key = `${clip.id}-${time.toFixed(3)}`;
  image.alt = "";
  image.className = "thumbnail";
  image.dataset.thumbnail = key;
  image.dataset.clip = String(clip.id);
  image.dataset.time = String(time);
  image.draggable = false;
  const cached = thumbnails.get(key);
  if (cached) image.src = cached;
  else if (cached === undefined) thumbnailObserver.observe(image);
  return image;
}

function clearThumbnails(container: HTMLElement): void {
  for (const image of container.querySelectorAll("img")) thumbnailObserver.unobserve(image);
  container.replaceChildren();
}

function clipDetails(clip: Clip, full: boolean): HTMLElement {
  const info = document.createElement("span");
  info.className = "clip-info";
  const title = document.createElement("strong");
  title.textContent = clip.name;
  const dates = document.createElement("small");
  dates.textContent = `${clip.captureDay ?? "撮影日不明"}　${formatTime(clip.duration)}`;
  info.append(title, dates);
  if (full) {
    if (clip.capturedAt) dates.title = clip.capturedAt;
    const details = document.createElement("small");
    details.textContent = `${clip.width} × ${clip.height}`;
    info.append(details);
    if (clip.relativePath !== clip.name) {
      const relativePath = document.createElement("small");
      relativePath.textContent = clip.relativePath;
      info.append(relativePath);
    }
  }
  return info;
}

function renderLibrary(): void {
  ui.libraryEmpty.hidden = clips.size > 0;
  ui.libraryEmpty.textContent = folder
    ? "このフォルダに対応する動画はありません。"
    : "ここに動画をドロップして追加できます。";
  clearThumbnails(ui.clips);
  appendRows(clips.values());
}

function appendRows(videos: Iterable<Clip>): void {
  for (const clip of videos) {
    const row = document.createElement("li");
    row.className = "clip-row";
    row.classList.toggle("current", clip.id === activeId);
    const check = document.createElement("input");
    check.type = "checkbox";
    check.checked = order.includes(clip.id);
    check.disabled = busy;
    check.setAttribute("aria-label", `${clip.relativePath} を結合対象にする`);
    check.addEventListener("change", () => {
      order = check.checked ? [...order, clip.id] : order.filter((id) => id !== clip.id);
      if (!manuallyOrdered) order = [...clips.keys()].filter((id) => order.includes(id));
      if (order.length === 0) manuallyOrdered = false;
      clearAppliedDuration();
      renderOrder();
      if (check.checked && (activeId === null || !order.includes(activeId))) {
        selectClip(clip.id);
      } else if (clip.id === activeId) {
        activeRange = -1;
        renderTimelineViewport();
        renderRanges();
      }
    });
    const select = document.createElement("button");
    select.type = "button";
    select.className = "clip-target";
    select.title = clip.relativePath;
    select.dataset.clip = String(clip.id);
    select.setAttribute("aria-current", clip.id === activeId ? "true" : "false");
    select.append(thumbnail(clip), clipDetails(clip, true));
    select.addEventListener("click", () => {
      if (!busy) selectClip(clip.id);
    });
    row.append(check, select);
    ui.clips.append(row);
  }
}

function handleFileDrag(event: DragDropEvent): void {
  if (event.type === "leave") {
    draggingFiles = false;
    ui.dropHint.hidden = true;
    return;
  }
  if (event.type === "enter") draggingFiles = event.paths.length > 0;
  // Wry passes WebView2 client pixels, but WKWebView points and GTK logical coordinates.
  const scale = navigator.platform.startsWith("Win") ? window.devicePixelRatio : 1;
  const { x, y } = event.position;
  const inside =
    !busy &&
    !document.querySelector("dialog[open]") &&
    ui.libraryBody.contains(document.elementFromPoint(x / scale, y / scale));
  ui.dropHint.hidden = event.type === "drop" || !draggingFiles || !inside;
  if (event.type !== "drop") return;
  draggingFiles = false;
  const { paths } = event;
  if (!inside || paths.length === 0) return;
  void run("動画を追加しています…", async () => {
    const { clips: added, failures } = await invoke<DropResult>("add_dropped_videos", {
      paths,
      tools: toolPaths,
    }).catch((error: unknown) => ({
      clips: [],
      failures: paths.map((path) => ({
        name: path.split(/[\\/]/).at(-1) || path,
        reason: String(error),
      })),
    }));
    for (const clip of added) clips.set(clip.id, clip);
    appendRows(added);
    ui.libraryEmpty.hidden = clips.size > 0;
    if (activeId === null && added[0]) selectClip(added[0].id);
    status();
    if (failures.length) {
      const notice = gui.notify({
        title: "追加できなかったファイル",
        message: failures.map(({ name, reason }) => `${name}：${reason}`).join("\n"),
      });
      notice.addEventListener("close", refreshUpdater, { once: true });
    }
  });
}

async function listenForFiles(): Promise<void> {
  await getCurrentWebview().onDragDropEvent(({ payload }) => handleFileDrag(payload));
}

if ("__TAURI_INTERNALS__" in window) {
  void listenForFiles().catch(() => status("動画のドロップを有効にできませんでした。", true));
}

function reorder(from: number, to: number): void {
  if (busy || from === to) return;
  order = moveClip(order, from, to);
  manuallyOrdered = true;
  renderOrder();
  ui.order.querySelector<HTMLElement>(`[data-clip="${from}"]`)?.focus();
}

// Native file drops replace HTML drag-and-drop in WebView2. Keep reordering in the page.
function bindOrderPointer(card: HTMLElement, id: number): void {
  let moved = false;
  card.addEventListener("click", () => {
    if (!busy && !moved) selectClip(id);
  });
  card.addEventListener("pointerdown", (start) => {
    if (busy || start.button !== 0 || !start.isPrimary) return;
    moved = false;
    if (order.length < 2) return;
    card.setPointerCapture(start.pointerId);
    const listeners = new AbortController();
    const options = { signal: listeners.signal };
    let target: HTMLElement | null = null;
    let scrollTimer: number | undefined;
    function hit(event: PointerEvent): HTMLElement | null {
      const item = document
        .elementFromPoint(event.clientX, event.clientY)
        ?.closest<HTMLElement>(".order-card");
      return item && item !== card ? item : null;
    }
    function cancel(): void {
      listeners.abort();
      window.clearTimeout(scrollTimer);
      card.classList.remove("dragging");
      target?.classList.remove("drop-target");
    }
    function updateTarget(event: PointerEvent): void {
      window.clearTimeout(scrollTimer);
      const { left, right, top, bottom } = ui.order.getBoundingClientRect();
      if (event.clientY >= top && event.clientY < bottom) {
        const previous = ui.order.scrollLeft;
        if (event.clientX < left + 24) ui.order.scrollLeft -= 12;
        else if (event.clientX > right - 24) ui.order.scrollLeft += 12;
        if (ui.order.scrollLeft !== previous) {
          scrollTimer = window.setTimeout(() => updateTarget(event), 24);
        }
      }
      target?.classList.remove("drop-target");
      target = hit(event);
      target?.classList.add("drop-target");
    }
    card.addEventListener(
      "pointermove",
      (event) => {
        if (event.pointerId !== start.pointerId || busy) return;
        if (!moved && Math.hypot(event.clientX - start.clientX, event.clientY - start.clientY) < 5)
          return;
        moved = true;
        card.classList.add("dragging");
        updateTarget(event);
      },
      options,
    );
    card.addEventListener(
      "pointerup",
      (event) => {
        if (event.pointerId !== start.pointerId) return;
        cancel();
        const to = moved ? hit(event) : null;
        if (to) {
          reorder(id, Number(to.dataset.clip));
          orderTip.hide();
        }
      },
      options,
    );
    card.addEventListener("pointercancel", cancel, options);
    card.addEventListener("lostpointercapture", cancel, options);
    document.addEventListener(
      "keydown",
      (event) => {
        if (event.key === "Escape") cancel();
      },
      options,
    );
  });
}

function renderOrder(): void {
  orderTip.hide();
  ui.orderEmpty.hidden = order.length > 0;
  ui.reorderHint.hidden = order.length < 2;
  clearThumbnails(ui.order);
  for (const [index, clip] of selectedClips().entries()) {
    const card = document.createElement("li");
    card.className = "order-card";
    card.dataset.clip = String(clip.id);
    card.tabIndex = 0;
    orderTip.bind(card, clip.name);
    card.setAttribute("aria-current", clip.id === activeId ? "true" : "false");
    const number = document.createElement("span");
    number.className = "order-number";
    number.textContent = String(index + 1);
    card.append(number, thumbnail(clip), clipDetails(clip, false));
    bindOrderPointer(card, clip.id);
    card.addEventListener("keydown", (event) => {
      if (busy) return;
      if (event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        selectClip(clip.id);
      }
      if (!event.altKey) return;
      const target =
        event.key === "ArrowLeft"
          ? order[index - 1]
          : event.key === "ArrowRight"
            ? order[index + 1]
            : undefined;
      if (target !== undefined) {
        event.preventDefault();
        reorder(clip.id, target);
      }
    });
    ui.order.append(card);
  }
}

function percent(time: number, duration: number): string {
  return `${duration > 0 ? (100 * time) / duration : 0}%`;
}

function maxTimelineScale(): number {
  return Math.max(1, Math.min(4096, (activeClip()?.duration ?? 0) / 3));
}

function visibleTimeline(duration: number): Range | undefined {
  const width = ui.timeline.getBoundingClientRect().width;
  const viewport = ui.timelineScroll.clientWidth;
  if (width <= 0 || viewport <= 0 || duration <= 0) return undefined;
  const left = Math.max(0, ui.timelineScroll.scrollLeft);
  return {
    start: (left / width) * duration,
    end: Math.min(duration, ((left + viewport) / width) * duration),
  };
}

function renderTimelineRuler(): void {
  ui.ruler.replaceChildren();
  const duration = activeClip()?.duration ?? 0;
  const visible = visibleTimeline(duration);
  if (!visible) return;
  const desiredStep = (duration * 90) / ui.timeline.getBoundingClientRect().width;
  if (desiredStep <= 0) return;
  const unit = 10 ** Math.floor(Math.log10(desiredStep));
  const step = Math.max(0.01, ([1, 2, 5].find((size) => size * unit >= desiredStep) ?? 10) * unit);
  for (let index = Math.ceil(visible.start / step); index <= visible.end / step; index++) {
    const time = index * step;
    const tick = document.createElement("span");
    tick.style.left = percent(time, duration);
    tick.textContent = formatTime(time, step < 1);
    if (index === 0) tick.dataset.start = "";
    if (time === duration) tick.dataset.end = "";
    ui.ruler.append(tick);
  }
}

function renderTimelineFrames(): void {
  clearThumbnails(ui.frames);
  const clip = activeClip();
  if (!clip || !order.includes(clip.id)) return;
  const visible = visibleTimeline(clip.duration);
  if (!visible) return;
  const width = ui.timeline.getBoundingClientRect().width;
  const interval = (clip.duration * ui.timelineScroll.clientWidth) / width / 8;
  for (let index = Math.floor(visible.start / interval); index < visible.end / interval; index++) {
    const start = index * interval;
    const end = Math.min(start + interval, clip.duration);
    const image = thumbnail(clip, (start + end) / 2);
    image.style.left = percent(start, clip.duration);
    image.style.width = percent(end - start, clip.duration);
    ui.frames.append(image);
  }
}

function scheduleTimelineFrames(): void {
  window.clearTimeout(frameRefresh);
  frameRefresh = window.setTimeout(renderTimelineFrames, 150);
}

function renderTimelineViewport(): void {
  renderTimelineRuler();
  scheduleTimelineFrames();
}

function centerTimeline(time: number, duration: number): void {
  const width = ui.timeline.getBoundingClientRect().width;
  ui.timelineScroll.scrollLeft = (time / duration) * width - ui.timelineScroll.clientWidth / 2;
}

function revealTimelineTime(time: number, duration: number): void {
  const visible = visibleTimeline(duration);
  if (visible && (time < visible.start || time > visible.end)) centerTimeline(time, duration);
}

function setTimelineZoom(value: number): void {
  const scale = maxTimelineScale() ** (value / 100);
  ui.timelineZoom.value = String(value);
  ui.timelineTrack.style.width = `${scale * 100}%`;
  const duration = activeClip()?.duration ?? 0;
  ui.timelineZoom.setAttribute(
    "aria-valuetext",
    value === 0 ? "全体表示" : `表示範囲 ${formatTime(duration / scale, true)}`,
  );
  if (value === 0) ui.timelineScroll.scrollLeft = 0;
  else centerTimeline(currentTime(), duration);
  renderTimelineViewport();
  ui.timelineFit.disabled = ui.timelineZoom.disabled || value === 0;
}

ui.timelineZoom.addEventListener("input", () => setTimelineZoom(ui.timelineZoom.valueAsNumber));
ui.timelineFit.addEventListener("click", () => setTimelineZoom(0));
ui.timelineScroll.addEventListener("scroll", renderTimelineViewport);
window.addEventListener("resize", renderTimelineViewport);

const kindLabels = { cap: "レンズキャップ", unscanned: "未検査", manual: "手作業" };

function rangeStyle(node: HTMLElement, range: Range, duration: number): void {
  // Keep even a subpixel range at the end of a long clip visible inside the track.
  node.style.left = `min(${percent(range.start, duration)}, 100% - var(--min-range-width))`;
  node.style.width = percent(range.end - range.start, duration);
  node.classList.toggle("narrow", (range.end - range.start) / duration < 0.11);
}

function renderRanges(): void {
  ui.ranges.replaceChildren();
  const clip = activeClip();
  const ranges = activeExclusions();
  ui.rangePicker.hidden = ranges.length === 0;
  const placeholder = new Option("除外区間を選択", "");
  placeholder.disabled = true;
  ui.rangePicker.replaceChildren(
    placeholder,
    ...ranges.map((range, index) => {
      const option = new Option(rangeTitle(range), String(index));
      option.className = range.kind;
      return option;
    }),
  );
  ui.rangePicker.value = activeRange < 0 ? "" : String(activeRange);
  const selected = ranges[activeRange];
  ui.rangePicker.className = selected?.kind ?? "";
  if (clip && !order.includes(clip.id))
    ui.editorNote.textContent = "この動画を結合対象にすると編集できます。";
  else if (selected?.kind === "unscanned")
    ui.editorNote.textContent = "プレビューで再生できても書き出せない場合があります。";
  else ui.editorNote.textContent = "";
  for (const [index, range] of ranges.entries()) {
    if (!clip) break;
    const item = document.createElement("div");
    item.className = `exclusion ${range.kind}`;
    item.classList.toggle("selected", index === activeRange);
    item.dataset.range = String(index);
    rangeStyle(item, range, clip.duration);
    const button = document.createElement("button");
    button.type = "button";
    button.title = rangeTitle(range);
    button.setAttribute("aria-label", button.title);
    button.setAttribute("aria-pressed", index === activeRange ? "true" : "false");
    const name = document.createElement("span");
    name.textContent = kindLabels[range.kind];
    button.append(name);
    button.addEventListener("click", () => {
      if (busy) return;
      selectRange(index);
      ui.ranges
        .querySelector<HTMLButtonElement>(`[data-range="${index}"] button`)
        ?.focus({ preventScroll: true });
    });
    item.append(button);
    for (const edge of ["start", "end"] as const) {
      const handle = document.createElement("span");
      handle.className = `handle ${edge}`;
      handle.setAttribute("aria-hidden", "true");
      handle.addEventListener("pointerdown", (event) => {
        if (busy || draggedRange || event.button !== 0) return;
        event.preventDefault();
        ui.timeline.setPointerCapture(event.pointerId);
        draggedRange = {
          index,
          edge,
          pointerId: event.pointerId,
          grabOffset: range[edge] - timelineTime(event.clientX, clip.duration),
        };
        editPreview(range[edge]);
      });
      item.append(handle);
    }
    ui.ranges.append(item);
  }
  renderRangeInputs();
  // Changing the editor height moves the order cards without scrolling the window.
  orderTip.reposition();
}

function renderRangeInputs(): void {
  const range = activeExclusions()[activeRange];
  ui.rangeControls.hidden = range === undefined;
  if (!range) return;
  ui.rangeKind.textContent = kindLabels[range.kind];
  ui.rangeKind.className = `range-kind ${range.kind}`;
  const precision = range.kind === "unscanned" ? 6 : 3;
  ui.rangeStart.value = String(Number(range.start.toFixed(precision)));
  ui.rangeEnd.value = String(Number(range.end.toFixed(precision)));
  ui.rangeReason.hidden = range.kind !== "manual";
  ui.rangeReason.value = range.reason ?? "";
}

function rangeTitle(range: Exclusion): string {
  return `${kindLabels[range.kind]} ${formatTime(range.start, true)} – ${formatTime(range.end, true)}`;
}

function editRange(index: number, edge: "start" | "end", time: number): Exclusion | undefined {
  const clip = activeClip();
  const range = activeExclusions()[index];
  if (!clip || !range) return undefined;
  const resized = resizeRange(range, edge, time, clip.duration);
  if (resized.start !== range.start || resized.end !== range.end) {
    Object.assign(range, resized);
    markExclusionsEdited(clip.id);
  }
  return range;
}

function timelineTime(clientX: number, duration: number): number {
  const bounds = ui.timeline.getBoundingClientRect();
  return ((clientX - bounds.left) / bounds.width) * duration;
}

function editPreview(time: number): void {
  ui.player.pause();
  resumePlayer = false;
  seekTo(time);
}

ui.timeline.addEventListener("pointermove", (event) => {
  const clip = activeClip();
  if (!draggedRange || draggedRange.pointerId !== event.pointerId || !clip || busy) return;
  const { index, edge, grabOffset } = draggedRange;
  const time = timelineTime(event.clientX, clip.duration) + grabOffset;
  const range = editRange(index, edge, Math.round(time * 1000) / 1000);
  const node = ui.ranges.querySelector<HTMLElement>(`[data-range="${index}"]`);
  if (range && node) {
    rangeStyle(node, range, clip.duration);
    renderRangeInputs();
    seekTo(range[edge]);
  }
});

function endRangeDrag(event: PointerEvent): void {
  if (draggedRange?.pointerId !== event.pointerId) return;
  draggedRange = null;
  renderRanges();
}

ui.timeline.addEventListener("pointerup", endRangeDrag);
ui.timeline.addEventListener("lostpointercapture", endRangeDrag);
ui.frames.addEventListener("click", (event) => {
  const clip = activeClip();
  if (clip && !busy) seekTo(timelineTime(event.clientX, clip.duration));
});

function renderTransport(): void {
  const clip = activeClip();
  const playing = !ui.player.paused && !ui.player.ended;
  ui.play.textContent = playing ? "❚❚" : "▶";
  ui.play.title = playing ? "一時停止" : "再生";
  ui.play.setAttribute("aria-label", ui.play.title);
  ui.seek.max = String(clip?.duration ?? 1);
  ui.duration.value = formatTime(clip?.duration ?? 0, true);
  for (const input of [ui.play, ui.seek]) input.disabled = !mediaReady;
  volume.setDisabled(!mediaReady);
  ui.speed.disabled = !clip;
  renderPosition();
}

function renderPosition(): void {
  const clip = activeClip();
  const current = currentTime();
  ui.seek.value = String(current);
  ui.position.value = formatTime(current, true);
  ui.playhead.hidden = !clip;
  ui.playhead.style.left = percent(Math.min(current, clip?.duration ?? 0), clip?.duration ?? 0);
}

function currentTime(): number {
  const clip = activeClip();
  if (!clip || !mediaReady) return wantedTime;
  const time = ui.player.currentTime - (clip.previewOffset ?? 0);
  return Math.max(0, Math.min(clip.duration, Math.round(time * 1e6) / 1e6));
}

function seekTo(time: number): void {
  const clip = activeClip();
  if (!clip) return;
  wantedTime = Math.max(0, Math.min(clip.duration, time));
  if (mediaReady) {
    const offset = clip.previewOffset ?? 0;
    ui.player.currentTime = Math.min(
      ui.player.duration || clip.duration + offset,
      wantedTime + offset,
    );
  }
  renderPosition();
}

function previewMessage(message: string): void {
  ui.previewEmpty.textContent = message;
  ui.previewEmpty.hidden = !message;
}

async function loadPreview(clip: Clip, version: number): Promise<void> {
  previewMessage(proxy ? "再生用のプレビューを準備しています…" : "プレビューを読み込んでいます…");
  try {
    const path = await invoke<string>("preview_path", { id: clip.id, proxy, tools: toolPaths });
    // A replacement can have the same path as the video cached by the webview.
    if (version === previewVersion)
      ui.player.src = `${convertFileSrc(path)}?folder=${folderVersion}`;
  } catch (error) {
    if (version === previewVersion) previewMessage(`プレビューを読み込めません。${String(error)}`);
  }
}

function selectClip(id: number | null, reload = false): void {
  if (id === activeId && !reload) return;
  activeId = id;
  activeRange = -1;
  draggedRange = null;
  previewVersion++;
  proxy = false;
  wantedTime = 0;
  resumePlayer = false;
  mediaReady = false;
  ui.player.pause();
  ui.player.removeAttribute("src");
  ui.player.load();
  const clip = activeClip();
  ui.previewName.textContent = clip?.relativePath ?? "";
  for (const select of ui.clips.querySelectorAll<HTMLButtonElement>("button[data-clip]")) {
    const isCurrent = Number(select.dataset.clip) === id;
    select.setAttribute("aria-current", String(isCurrent));
    select.parentElement?.classList.toggle("current", isCurrent);
  }
  for (const card of ui.order.querySelectorAll<HTMLElement>("[data-clip]"))
    card.setAttribute("aria-current", String(Number(card.dataset.clip) === id));
  clearThumbnails(ui.frames);
  setTimelineZoom(0);
  renderRanges();
  renderTransport();
  renderButtons();
  if (clip) void loadPreview(clip, previewVersion);
  else previewMessage("動画を選ぶとプレビューできます。");
}

ui.player.addEventListener("loadedmetadata", () => {
  mediaReady = true;
  previewMessage("");
  ui.player.playbackRate = Number(ui.speed.value);
  seekTo(wantedTime);
  if (resumePlayer) void ui.player.play().catch((error: unknown) => status(String(error), true));
  renderTransport();
});
ui.player.addEventListener("error", () => {
  const clip = activeClip();
  if (!clip || !ui.player.hasAttribute("src")) return;
  if (mediaReady) {
    wantedTime = currentTime();
    resumePlayer = !ui.player.paused;
  }
  mediaReady = false;
  renderTransport();
  if (proxy) {
    previewMessage("この動画をプレビューできません。");
    return;
  }
  proxy = true;
  void loadPreview(clip, previewVersion);
});
ui.player.addEventListener("timeupdate", () => {
  const clip = activeClip();
  if (clip && mediaReady && !ui.player.paused && currentTime() >= clip.duration) ui.player.pause();
  renderPosition();
});
for (const event of ["play", "pause", "ended"]) ui.player.addEventListener(event, renderTransport);
ui.player.addEventListener("click", () => ui.play.click());
ui.play.addEventListener("click", () => {
  if (ui.player.paused) {
    if (ui.player.ended || currentTime() >= (activeClip()?.duration ?? 0)) seekTo(0);
    void ui.player.play().catch((error: unknown) => status(String(error), true));
  } else ui.player.pause();
});
ui.seek.addEventListener("input", () => seekTo(ui.seek.valueAsNumber));
ui.speed.addEventListener("change", () => {
  ui.player.playbackRate = Number(ui.speed.value);
});

function showFolder(next: Folder): void {
  folder = next.root;
  folderVersion++;
  thumbnailObserver.disconnect();
  thumbnails.clear();
  thumbnailQueue.clear();
  clips = new Map(next.clips.map((clip) => [clip.id, clip]));
  order = [];
  manuallyOrdered = false;
  exportedEdits = null;
  exclusions.clear();
  unappliedExclusions.clear();
  clearAppliedDuration();
  ui.folderPath.textContent = next.root;
  ui.folderGuide.hidden = true;
  ui.folderInfo.hidden = false;
  ui.folderPath.scrollTop = 0;
  renderLibrary();
  ui.clips.scrollTop = 0;
  renderOrder();
  selectClip(next.clips[0]?.id ?? null, true);
  status(next.warnings.join("\n"), next.warnings.length > 0);
}

ui.chooseFolder.addEventListener("click", () => {
  void run("動画一覧を読み込んでいます…", async () => {
    const next = await invoke<Folder | null>("open_folder", { tools: toolPaths });
    if (next) showFolder(next);
    else status();
  });
});

function refreshError(title: string, error: unknown): void {
  const notice = gui.notify({ title, message: String(error) });
  notice.addEventListener("close", () => {
    if (!busy) ui.refreshFolder.focus({ preventScroll: true });
    refreshUpdater();
  });
}

async function refreshFolder(): Promise<void> {
  await run("", async () => {
    status();
    showProgress("動画一覧を更新中");
    let next: Folder;
    try {
      next = await invokeWithProgress<Folder>("refresh_folder", "動画一覧の更新", {});
    } catch (error) {
      if (error === "operation_cancelled") throw error;
      refreshError("動画一覧を更新できませんでした", error);
      return;
    } finally {
      ui.progress.hidden = true;
    }
    showFolder(next);
  });
  if (!document.querySelector("dialog[open]")) ui.refreshFolder.focus({ preventScroll: true });
}

ui.refreshFolder.addEventListener("click", (event) => {
  if (!folder || busy || event.detail > 1 || document.querySelector("dialog[open]")) return;
  if (!hasUnsavedEdits()) {
    void refreshFolder();
    return;
  }
  ui.refreshFolder.focus({ preventScroll: true });
  gui.confirm({
    title: "動画一覧を更新しますか？",
    message: "保存されていない編集内容は失われます。現在のフォルダを再検索します。",
    confirmLabel: "更新する",
    onConfirm: () => void refreshFolder(),
  });
});

function setExclusions(id: number, ranges: Exclusion[]): void {
  if (ranges.length) exclusions.set(id, ranges);
  else exclusions.delete(id);
  markExclusionsEdited(id);
}

function replaceDetectedRanges(id: number, caps: Range[], unscanned: Range[]): void {
  const detected = [
    ...caps.map((range): Exclusion => ({ ...range, kind: "cap" })),
    ...unscanned.map((range): Exclusion => ({ ...range, kind: "unscanned" })),
  ].sort((a, b) => a.start - b.start);
  const existing = rangesFor(id);
  const previous = existing.filter((range) => range.kind !== "manual");
  if (
    previous.length === detected.length &&
    previous.every(({ kind, start, end }, index) => {
      const range = detected[index];
      return range?.kind === kind && start === range.start && end === range.end;
    })
  )
    return;
  setExclusions(id, [...detected, ...existing.filter((range) => range.kind === "manual")]);
}

function applyScanResults(scan: Scan): void {
  let count = 0;
  let inspected = false;
  const incomplete: string[] = [];
  const errors: string[] = [];
  for (const { id, ranges, unscanned = [], error } of scan.clips) {
    const clip = clips.get(id);
    if (error) {
      errors.push(`${clip?.relativePath ?? id}　${error}`);
      continue;
    }
    count += ranges.length;
    const allMissing = unscanned[0]?.start === 0 && unscanned[0].end === clip?.duration;
    if (!allMissing) inspected = true;
    if (unscanned.length) {
      const label = allMissing ? "全区間が未検査" : `未検査 ${unscanned.length}区間`;
      incomplete.push(`${clip?.relativePath ?? id}　${label}`);
    }
    replaceDetectedRanges(id, ranges, unscanned);
  }
  activeRange = -1;
  renderRanges();
  if (inspected && !incomplete.length && !errors.length) {
    showProgress(`${count}件のキャップ候補を検出しました。`, 100);
    return;
  }
  ui.progress.hidden = true;
  let summary = "映像をまったく検査できませんでした。";
  if (inspected) {
    summary = count
      ? `検査済みの範囲でキャップ候補を${count}件検出しました。`
      : "検査済みの範囲にキャップ候補はありませんでした。";
  }
  if (incomplete.length) summary += "未検査の部分を除外区間に追加しました。";
  status([summary, ...incomplete, ...errors].join("\n"), errors.length > 0);
}

ui.scan.addEventListener("click", () => {
  void run("", async () => {
    status();
    showProgress("レンズキャップ区間のスキャンを開始中", null, selectedVideosDetail());
    const scan = await invokeWithProgress<Scan>("scan_caps", "レンズキャップ区間のスキャン", {
      ids: order,
    });
    applyScanResults(scan);
  });
});

ui.addRange.addEventListener("click", () => {
  const clip = activeClip();
  if (!clip || !order.includes(clip.id)) return;
  const range: Exclusion = { ...addRange(currentTime(), clip.duration), kind: "manual" };
  const next = [...activeExclusions(), range];
  setExclusions(clip.id, next);
  activeRange = next.length - 1;
  revealTimelineTime(range.start, clip.duration);
  renderRanges();
  ui.rangeStart.focus({ preventScroll: true });
});
function selectRange(index: number): void {
  const range = activeExclusions()[index];
  const clip = activeClip();
  if (!clip || !range || busy) return;
  activeRange = index;
  if (range.kind === "unscanned") editPreview(range.start);
  else seekTo(range.start);
  revealTimelineTime(range.start, clip.duration);
  renderRanges();
}
ui.rangePicker.addEventListener("change", () => selectRange(Number(ui.rangePicker.value)));
ui.rangeReason.addEventListener("input", () => {
  const clip = activeClip();
  const range = activeExclusions()[activeRange];
  if (!clip || !range || range.kind !== "manual" || busy) return;
  const reason = ui.rangeReason.value.trim();
  if (reason === (range.reason ?? "")) return;
  if (reason) range.reason = reason;
  else delete range.reason;
  markExclusionsEdited(clip.id);
});
ui.removeRange.addEventListener("click", () => {
  if (activeId === null || activeRange < 0) return;
  setExclusions(
    activeId,
    activeExclusions().filter((_, index) => index !== activeRange),
  );
  activeRange = -1;
  renderRanges();
  ui.addRange.focus({ preventScroll: true });
});
for (const [input, edge] of [
  [ui.rangeStart, "start"],
  [ui.rangeEnd, "end"],
] as const) {
  input.addEventListener("change", () => {
    const clip = activeClip();
    if (!clip || busy) return;
    const resized = editRange(activeRange, edge, input.valueAsNumber);
    if (resized) {
      editPreview(resized[edge]);
      revealTimelineTime(resized[edge], clip.duration);
    }
    renderRanges();
  });
}
ui.apply.addEventListener("click", () => {
  void run("除外区間を確認しています…", async () => {
    const edits = selectedEdits();
    appliedDuration = await invoke<number>("apply_edits", { clips: edits });
    for (const { id } of edits) unappliedExclusions.delete(id);
    status();
  });
});

function fillList(list: HTMLUListElement, items: string[]): void {
  list.replaceChildren();
  for (const item of items) {
    const row = document.createElement("li");
    row.textContent = item;
    list.append(row);
  }
}

function exportSummary(plan: Reencode, previousMode?: ExportMode) {
  if (plan.unverifiedAudioSources.length) {
    const sources = plan.unverifiedAudioSources.map((number) => `素材${number}`).join("、");
    return {
      title: "書き出せません",
      message: `${sources}の使用区間の音声を確認できません。\n音声を失うおそれがあるため、\n書き出しは行いません。`,
    };
  }
  if (plan.kind === "exclude") {
    return {
      title: plan.excludedRanges ? "自動除外の確認" : "連結の確認",
      message: plan.excludedRanges
        ? "読み取れる区間を再エンコードせずに連結します。"
        : "再エンコードせずに連結します。",
    };
  }
  const partial = plan.kind === "partial";
  const reason =
    previousMode === "copy"
      ? "無劣化コピーの結果を検証できなかったため"
      : previousMode === "exclude"
        ? "素材ごとの処理結果を検証できなかったため"
        : partial
          ? "映像や音声の設定をそろえるため"
          : "素材の形式が異なるため";
  return {
    title: partial ? "部分再エンコードの確認" : "再エンコードの確認",
    message: `${reason}、${partial ? "必要な部分だけ" : "全体"}を再エンコードします。`,
  };
}

async function approveReencode(plan: Reencode, previousMode?: ExportMode): Promise<boolean> {
  const blocked = plan.unverifiedAudioSources.length > 0;
  const reencode = !blocked && (plan.kind === "partial" || plan.kind === "full");
  if (reencode && ui.settingsSkipReencode.checked) return true;

  ui.progress.hidden = true;
  const summary = exportSummary(plan, previousMode);
  status(blocked ? "書き出せません。" : `${summary.title}待ちです。`, blocked);
  let approved = false;
  const dialog = blocked
    ? gui.notify(summary)
    : gui.confirm({
        ...summary,
        confirmLabel: "承認して書き出す",
        onConfirm: () => {
          approved = true;
        },
      });
  if (reencode && ui.settingsCompletionSound.checked) {
    // Only a displayed prompt waits for the user. Playback must never block approval.
    void invoke("play_confirmation_sound").catch(() => {});
  }
  if (!blocked) {
    const effects = [];
    if (plan.excludedRanges > 0)
      effects.push(`読み取れない区間を映像・音声ごと除外：${plan.excludedRanges}区間`);
    if (plan.silencedRanges > 0) effects.push(`音声の欠損を無音で補完：${plan.silencedRanges}区間`);
    if (effects.length) {
      const list = document.createElement("ul");
      fillList(list, effects);
      list.id = "export-effects";
      dialog.querySelector("footer")!.before(list);
      dialog.setAttribute(
        "aria-describedby",
        `${dialog.getAttribute("aria-describedby")} ${list.id}`,
      );
    }
  }
  await showExportDetails(dialog, plan.reason, plan.changes);
  if (!approved && !blocked) status("書き出しを取り消しました。");
  return approved;
}

async function showVerificationFailure(reason: string): Promise<void> {
  ui.progress.hidden = true;
  status("書き出しを中断しました。", true);
  const dialog = gui.notify({
    title: "書き出しエラー",
    message:
      "再エンコード後の検証に失敗しました。追加の再エンコードは行わず、書き出しを中断しました。",
  });
  dialog.classList.add("export-error");
  const close = dialog.querySelector("footer button")!;
  close.textContent = "閉じる";
  close.classList.add("gui-primary");
  await showExportDetails(dialog, reason);
}

async function showExportDetails(
  dialog: HTMLDialogElement,
  message: string,
  changes: string[] = [],
): Promise<void> {
  dialog.classList.add("export-approval");
  const details = document.createElement("details");
  const label = document.createElement("summary");
  label.textContent = "詳細";
  const reason = document.createElement("p");
  reason.textContent = message;
  details.append(label, reason);
  if (changes.length) {
    const list = document.createElement("ul");
    fillList(list, changes);
    details.append(list);
  }
  dialog.querySelector("footer")!.before(details);
  await new Promise<void>((resolve) =>
    dialog.addEventListener("close", () => resolve(), { once: true }),
  );
}

function progressHandler(selection: string): (update: ProgressUpdate) => void {
  let encoding = "エンコード中";
  return (update) => {
    switch (update.stage) {
      case "scan": {
        const clipTime = progressTime(update.processed, update.duration);
        const totalTime =
          update.count > 1 && update.scanned !== null
            ? `　合計 ${progressTime(update.scanned, update.total)}`
            : "";
        showProgress(
          "レンズキャップ区間をスキャン中",
          measuredPercent(update.scanned, update.total),
          `${update.index} / ${update.count} 本目：${update.name}（${clipTime}）${totalTime}`,
        );
        break;
      }
      case "step":
        showProgress(update.label, null, update.detail || selection);
        break;
      case "counted": {
        const { label, detail, completed, total, unit } = update;
        const counts = `${total}${unit}のうち${completed}${unit}完了`;
        showProgress(
          label,
          measuredPercent(completed, total),
          [counts, detail].filter(Boolean).join("　"),
        );
        break;
      }
      case "gpu_unavailable":
        encoding = update.retry ? "CPUで再処理中" : "CPUでエンコード中";
        showProgress("CPUに切り替え中", null, update.reason);
        break;
      case "timed":
      case "concat":
      case "encode": {
        const label =
          update.stage === "timed"
            ? update.label
            : update.stage === "concat"
              ? "動画を連結中"
              : encoding;
        const { processed, duration, detail } = update;
        showProgress(
          label,
          measuredPercent(processed, duration),
          [detail || selection, progressTime(processed, duration)].filter(Boolean).join("　"),
        );
        break;
      }
      case "verify":
        showProgress("出力を検証中", null, selection);
        break;
    }
  };
}

async function exportVideo(mode: ExportMode, reason?: string): Promise<ExportResult> {
  const name = {
    copy: "再エンコードなしの連結",
    exclude: "自動除外後の連結",
    partial: "部分再エンコード",
    full: "全体の再エンコード",
  }[mode];
  status(reason ? `${name}を開始します。\n${reason}` : "");
  showProgress("保存先を確認中", null, selectedVideosDetail());
  return invokeWithProgress<ExportResult>("export_video", name, {
    partial: mode === "partial" || mode === "exclude",
    reencode: mode === "full",
  });
}

function formatRecord(record: string): string {
  try {
    const data: unknown = JSON.parse(record);
    return JSON.stringify(data, null, 2);
  } catch {
    return record;
  }
}

function reconcileClips(next: Clip[]): void {
  // The native refresh only reuses IDs for the same, unchanged file.
  const updated = new Map(next.map((clip) => [clip.id, clip]));
  for (const id of clips.keys()) {
    if (updated.has(id)) continue;
    exclusions.delete(id);
    unappliedExclusions.delete(id);
  }
  clips = updated;
  folderVersion++;
  for (const cache of [thumbnails, thumbnailQueue]) {
    for (const key of cache.keys()) {
      if (!clips.has(Number(key.split("-")[0]))) cache.delete(key);
    }
  }
  const previousCount = order.length;
  order = order.filter((id) => clips.has(id));
  if (!order.length) manuallyOrdered = false;
  if (order.length !== previousCount) clearAppliedDuration();
  renderLibrary();
  renderOrder();
  if (!activeClip()) {
    selectClip(order[0] ?? clips.keys().next().value ?? null);
  } else {
    ui.previewName.textContent = activeClip()?.relativePath ?? "";
  }
}

async function refreshAfterExport(result: SavedExport): Promise<void> {
  const summary = ui.status.textContent ?? "";
  showProgress("動画一覧を更新中");
  try {
    const next = await invokeWithProgress<LibraryUpdate>(
      "refresh_after_export",
      "動画一覧の更新",
      {},
    );
    reconcileClips(next.clips);
    status(summary);
    if (next.warnings.length) {
      refreshError(
        "書き出しは完了しましたが、一部の動画を確認できませんでした",
        next.warnings.join("\n"),
      );
    }
  } catch (error) {
    if (error === "operation_cancelled")
      status("書き出しは完了しました。動画一覧の更新を中止しました。");
    else refreshError("書き出しは完了しましたが、動画一覧を更新できませんでした", error);
  } finally {
    showProgress("書き出しました。", 100, result.path);
  }
}

function resultError(message = ""): void {
  ui.resultError.textContent = message;
  ui.resultError.hidden = !message;
}

async function showExportResult(result: SavedExport): Promise<void> {
  ui.resultPath.textContent = result.path;
  ui.resultVideoProcessing.textContent = result.videoProcessing;
  ui.record.textContent = formatRecord(result.record);
  ui.resultCount.textContent = `対象の元動画：${result.sources.length}件`;
  fillList(ui.resultFiles, result.sources);
  ui.resultSources.hidden = false;
  ui.resultTrashPrompt.hidden = !result.postExportActions;
  ui.resultTrashReport.hidden = true;
  ui.result.classList.toggle("gui-notice", !result.postExportActions);
  ui.keepSources.textContent = result.postExportActions ? "元動画を残す" : "OK";
  ui.keepSources.disabled = false;
  ui.openResult.hidden = !result.postExportActions;
  ui.openResult.disabled = false;
  ui.trashSources.hidden = !result.postExportActions;
  ui.trashSources.disabled = false;
  resultError();

  const listeners = new AbortController();
  const options = { signal: listeners.signal };
  let moving = false;
  ui.result.addEventListener(
    "cancel",
    (event) => {
      if (moving) event.preventDefault();
    },
    options,
  );
  ui.keepSources.addEventListener("click", () => ui.result.close(), options);
  ui.openResult.addEventListener(
    "click",
    async () => {
      ui.openResult.disabled = true;
      ui.trashSources.disabled = true;
      resultError();
      try {
        await invoke("open_exported_video");
      } catch (error) {
        if (!listeners.signal.aborted) {
          resultError(`動画を確認するためのプレイヤーを開けませんでした。\n${String(error)}`);
        }
      } finally {
        if (!listeners.signal.aborted) {
          ui.openResult.disabled = false;
          ui.trashSources.disabled = false;
        }
      }
    },
    options,
  );
  ui.trashSources.addEventListener(
    "click",
    async () => {
      moving = true;
      ui.keepSources.disabled = true;
      ui.openResult.disabled = true;
      ui.trashSources.disabled = true;
      resultError();
      try {
        const { movedIds, failures } = await invoke<TrashResult>("trash_export_sources");
        const summary = `${movedIds.length}件の元動画をゴミ箱に移しました。`;
        if (movedIds.length) {
          const moved = new Set(movedIds);
          reconcileClips([...clips.values()].filter((clip) => !moved.has(clip.id)));
          status(summary);
        }
        if (!failures.length) {
          ui.result.close();
          return;
        }
        ui.resultTrashSummary.textContent = `${summary} ${failures.length}件を移せませんでした。`;
        fillList(
          ui.resultTrashFailures,
          failures.map(({ name, reason }) => `${name}：${reason}`),
        );
        ui.resultSources.hidden = true;
        ui.trashSources.hidden = true;
        ui.resultTrashReport.hidden = false;
        ui.result.classList.add("gui-notice");
        ui.keepSources.textContent = "OK";
      } catch (error) {
        resultError(`ゴミ箱に移せませんでした。\n${String(error)}`);
      } finally {
        moving = false;
        ui.keepSources.disabled = false;
        ui.openResult.disabled = false;
        ui.trashSources.disabled = false;
        if (ui.result.open) ui.keepSources.focus();
      }
    },
    options,
  );

  const closed = new Promise<void>((resolve) => {
    ui.result.addEventListener("close", () => resolve(), { once: true });
  });
  ui.result.showModal();
  ui.keepSources.focus();
  await closed;
  listeners.abort();
  await invoke("dismiss_export_result");
  await refreshAfterExport(result);
  // Only the sources still in the library can be edited after post-export cleanup.
  exportedEdits = JSON.stringify(selectedEdits());
}

const toolPathsKey = "video-trim-merger.toolPaths";
const gpuPreferenceKey = "video-trim-merger.useGpu";
const skipReencodePreferenceKey = "video-trim-merger.skipReencodeConfirmation";
const soundPreferenceKey = "video-trim-merger.completionSound";

function readPreference(key: string): boolean | null {
  try {
    const saved = window.localStorage.getItem(key);
    return saved === null ? null : saved === "true";
  } catch {
    return false;
  }
}

let toolSaveFailed = false;
function savePreference(key: string, value: boolean | string, label: string): void {
  try {
    window.localStorage.setItem(key, String(value));
    if (key === toolPathsKey) toolSaveFailed = false;
  } catch {
    // A path is saved on every keystroke. Report a continuous outage once.
    if (key === toolPathsKey) {
      if (toolSaveFailed) return;
      toolSaveFailed = true;
    }
    const notice = gui.notify({
      title: `${label}の設定を保存できませんでした`,
      message: "今回の起動中のみ適用します。",
    });
    notice.addEventListener("close", refreshUpdater, { once: true });
  }
}

ui.settingsSkipReencode.checked = readPreference(skipReencodePreferenceKey) ?? false;
ui.settingsSkipReencode.addEventListener("change", () => {
  savePreference(skipReencodePreferenceKey, ui.settingsSkipReencode.checked, "再エンコードの確認");
});

ui.settingsCompletionSound.checked = readPreference(soundPreferenceKey) ?? false;
ui.settingsCompletionSound.addEventListener("change", () => {
  savePreference(soundPreferenceKey, ui.settingsCompletionSound.checked, "効果音");
});

// Only an absent choice follows the probe. Older versions also stored "false"
// after a failed probe, which cannot be distinguished from a manual opt-out.
let gpuPreference = readPreference(gpuPreferenceKey);
let gpuStatus: GpuStatus | null = null;
let gpuRevision = 0;
let gpuTimer: number | undefined;

function readToolPaths(): ToolPaths {
  const automatic = { ffmpeg: "", ffprobe: "" };
  try {
    const saved = window.localStorage.getItem(toolPathsKey);
    if (saved === null) return automatic;
    const { ffmpeg, ffprobe } = JSON.parse(saved) as ToolPaths;
    if (typeof ffmpeg === "string" && typeof ffprobe === "string") return { ffmpeg, ffprobe };
  } catch {
    // Report unreadable storage and malformed data in the same way.
  }
  const notice = gui.notify({
    title: "動画処理の設定を読み込めませんでした",
    message: "実行ファイルを自動検出します。設定の「動画処理」でパスを確認してください。",
  });
  notice.addEventListener("close", () => refreshUpdater(), { once: true });
  return automatic;
}

let toolPaths = readToolPaths();
let editedPaths = toolPaths;

// Never launch an intermediate executable while the user is still typing.
function applyToolPaths(): void {
  if (editedPaths === toolPaths) return;
  const changed = editedPaths.ffmpeg !== toolPaths.ffmpeg;
  toolPaths = editedPaths;
  if (changed) {
    for (const [key, image] of thumbnails) {
      if (!image) thumbnails.delete(key);
    }
    for (const target of document.querySelectorAll("img[data-thumbnail]:not([src])")) {
      thumbnailObserver.observe(target);
    }
  }
  gpuTimer = window.setTimeout(() => void checkGpu(), 500);
}

const mediaSettings = mountMediaToolSettings({
  paths: toolPaths,
  onChange(paths) {
    editedPaths = paths;
    savePreference(toolPathsKey, JSON.stringify(paths), "動画処理");
    setGpuStatus(null);
  },
  onApply: applyToolPaths,
  onGpu: setGpuStatus,
});

function setGpuStatus(result: GpuStatus | null): void {
  clearTimeout(gpuTimer);
  gpuRevision++;
  gpuStatus = result;
  renderSettings();
}

function exportGpuMode(): GpuMode {
  if (gpuPreference === false) return "off";
  if (!gpuStatus) return "checking";
  return gpuStatus.available ? "enabled" : "unavailable";
}

function renderSettings(): void {
  mediaSettings.setDisabled(busy);
  ui.settingsUseGpu.checked = gpuPreference ?? !!gpuStatus?.available;
  ui.settingsUseGpu.disabled = busy || !gpuStatus?.available;
  ui.settingsSkipReencode.disabled = busy;
  ui.settingsCompletionSound.disabled = busy;
  if (gui.settingsButton) gui.settingsButton.disabled = busy;
}

async function checkGpu(): Promise<void> {
  const revision = gpuRevision;
  const result = await invoke<GpuStatus>("gpu_status", { tools: toolPaths }).catch(() => ({
    available: false,
  }));
  if (revision === gpuRevision) setGpuStatus(result);
}

ui.settingsUseGpu.addEventListener("change", () => {
  if (ui.settingsUseGpu.disabled) return;
  gpuPreference = ui.settingsUseGpu.checked;
  savePreference(gpuPreferenceKey, gpuPreference, "GPU支援");
});

ui.export.addEventListener("click", () => {
  if (busy || order.length === 0 || needsExclusionToSave()) return;
  if (hasUnappliedExclusions()) {
    ui.progress.hidden = true;
    status(unappliedExclusionsMessage, true);
    return;
  }
  void run(`書き出す動画と保存先を確認中…　${selectedVideosDetail()}`, async () => {
    const edits = selectedEdits();
    const singleClip = edits.length === 1;
    const plan = await invokeWithProgress<ExportPlan | null>(
      "prepare_export",
      "書き出しの準備",
      // Keep this decision through retries even if the probe finishes during the save dialog.
      { clips: edits, gpuMode: exportGpuMode() },
    );
    if (!plan) {
      status("書き出しを取り消しました。");
      return;
    }
    let conversion = plan.reencode;
    let previousMode: ExportMode | undefined;
    while (true) {
      const mode: ExportMode = conversion ? (conversion.kind ?? "full") : "copy";
      if (previousMode === "full" || previousMode === mode) {
        throw new Error("書き出しを完了できませんでした。");
      }
      if (conversion && (!singleClip || conversion.unverifiedAudioSources.length)) {
        if (!(await approveReencode(conversion, previousMode))) return;
      }
      if (!previousMode) ui.player.pause();
      const result = await exportVideo(mode, singleClip ? conversion?.reason : undefined);
      if ("verificationFailure" in result) {
        await showVerificationFailure(result.verificationFailure);
        return;
      }
      if ("retry" in result) {
        previousMode = mode;
        conversion = result.retry;
        continue;
      }
      showProgress("書き出しました。", 100, result.path);
      await showExportResult(result);
      return;
    }
  });
});

let requestedInSettings = false;
function deferUpdate(): boolean {
  if (busy || document.querySelector("dialog.gui-dialog[open]:not(.gui-settings)")) return true;
  if (gui.settingsDialog?.open) return !requestedInSettings;
  return order.length > 0 || exclusions.size > 0;
}

const refreshUpdater = startUpdater(deferUpdate, appVersion ? { gui } : {});
gui.versionBadge.querySelector("button")?.addEventListener("click", () => {
  // A startup offer may already be waiting behind settings or the current edit.
  requestedInSettings = true;
  refreshUpdater();
});
gui.settingsDialog?.addEventListener("close", () => {
  applyToolPaths();
  void queueThumbnail();
  requestedInSettings = false;
  refreshUpdater();
});
void checkGpu();
renderTransport();
renderButtons();
