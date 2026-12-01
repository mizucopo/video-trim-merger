import { Channel, convertFileSrc, invoke } from "@tauri-apps/api/core";
import {
  addRange,
  formatTime,
  moveClip,
  outputName,
  resizeRange,
  type Clip,
  type Exclusion,
  type Range,
} from "./lib/edits";

type Folder = { root: string; clips: Clip[]; warnings: string[] };
type Scan = { clips: { id: number; ranges: Range[]; error?: string | null }[] };
type ScanProgress = {
  index: number;
  count: number;
  name: string;
  processed: number | null;
  duration: number;
  scanned: number | null;
  total: number;
};
type Applied = { root: string; suggestedName: string; duration: number };
type Reencode = { reason: string; changes: string[] };
type ExportPlan = { path: string; overwrite: boolean; reencode: Reencode | null };
type SavedExport = {
  path: string;
  record: string;
  sources: string[];
};
type ExportResult = SavedExport | { retry: Reencode };
type TrashResult = {
  movedIds: number[];
  failures: { name: string; reason: string }[];
};
type ExportProgress =
  | { stage: "preparing" | "verify" | "save" }
  | { stage: "concat" | "encode"; processed: number | null; duration: number };
type DraggedRange = {
  index: number;
  edge: "start" | "end";
  pointerId: number;
  grabOffset: number;
};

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
  folderInfo: element("div", "folder-info"),
  folderName: element("strong", "folder-name"),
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
  back: element("button", "back"),
  forward: element("button", "forward"),
  volume: element("input", "volume"),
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
  outputName: element("input", "output-name"),
  applyState: element("span", "apply-state"),
  export: element("button", "export"),
  status: element("p", "status"),
  progress: element("div", "task-progress"),
  progressLabel: element("span", "progress-label"),
  progressPercent: element("span", "progress-percent"),
  progressBar: element("progress", "progress-bar"),
  progressDetail: element("p", "progress-detail"),
  save: element("dialog", "save-dialog"),
  saveForm: element("form", "save-form"),
  saveName: element("input", "save-name"),
  saveDirectory: element("output", "save-directory"),
  chooseDestination: element("button", "choose-destination"),
  saveError: element("p", "save-error"),
  cancelSave: element("button", "cancel-save"),
  submitSave: element("button", "submit-save"),
  confirm: element("dialog", "confirm-dialog"),
  confirmHeading: element("h2", "confirm-heading"),
  confirmMessage: element("p", "confirm-message"),
  confirmChanges: element("ul", "confirm-changes"),
  confirmAction: element("button", "confirm-action"),
  result: element("dialog", "result-dialog"),
  resultPath: element("p", "result-path"),
  record: element("pre", "record"),
  resultSources: element("div", "result-sources"),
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

let folder: Folder | null = null;
let clips = new Map<number, Clip>();
let order: number[] = [];
let manuallyOrdered = false;
let activeId: number | null = null;
let activeRange = -1;
let draggedClip: number | null = null;
let draggedRange: DraggedRange | null = null;
let exclusions = new Map<number, Exclusion[]>();
let applied: Applied | null = null;
let customName = false;
let destination = "";
let saveNameEdited = false;
let busy = false;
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
  const elapsed = processed === null ? "—" : formatTime(processed, true);
  return `${elapsed} / ${formatTime(duration, true)}`;
}

async function invokeWithProgress<Result, Update>(
  command: string,
  args: Record<string, unknown>,
  update: (value: Update) => void,
): Promise<Result> {
  const progress = new Channel(update);
  try {
    return await invoke<Result>(command, { ...args, progress });
  } finally {
    progress.onmessage = () => {};
  }
}

function saveError(message = ""): void {
  ui.saveError.textContent = message;
  ui.saveError.hidden = message === "";
}

function setBusy(value: boolean): void {
  busy = value;
  renderButtons();
  if (!busy) void queueThumbnail();
}

async function run(
  message: string,
  operation: () => Promise<void>,
  onError = status,
): Promise<void> {
  if (busy) return;
  ui.progress.hidden = true;
  if (message) status(message);
  setBusy(true);
  try {
    await operation();
  } catch (error) {
    ui.progress.hidden = true;
    onError(String(error), true);
  } finally {
    setBusy(false);
  }
}

function invalidate(updateName = false): void {
  applied = null;
  if (updateName && !customName) ui.outputName.value = outputName(selectedClips());
  renderButtons();
}

function renderButtons(): void {
  const selected = activeId !== null && order.includes(activeId);
  ui.chooseFolder.disabled = busy;
  ui.scan.disabled = busy || order.length === 0;
  ui.scan.textContent = order.length
    ? `選択した${order.length}本をスキャン`
    : "選択した動画をスキャン";
  ui.addRange.disabled = busy || !selected;
  ui.apply.disabled = busy || order.length === 0;
  ui.export.disabled = busy || applied === null;
  ui.outputName.disabled = busy;
  ui.rangeStart.disabled = busy;
  ui.rangeEnd.disabled = busy;
  ui.rangePicker.disabled = busy;
  ui.rangeReason.disabled = busy;
  ui.removeRange.disabled = busy;
  ui.timelineZoom.disabled = busy || !selected || maxTimelineScale() === 1;
  ui.timelineFit.disabled = ui.timelineZoom.disabled || ui.timelineZoom.valueAsNumber === 0;
  ui.chooseDestination.disabled = busy;
  ui.cancelSave.disabled = busy;
  ui.submitSave.disabled = busy;
  ui.saveName.disabled = busy;
  for (const checkbox of ui.clips.querySelectorAll("input")) checkbox.disabled = busy;
  if (applied) ui.applyState.textContent = `除外適用済み · ${formatTime(applied.duration, true)}`;
  else ui.applyState.textContent = "除外未適用";
  ui.applyState.classList.toggle("applied", applied !== null);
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
  if (busy || thumbnailLoading) return;
  const entry = thumbnailQueue.entries().next().value;
  if (!entry) return;
  const [key, request] = entry;
  thumbnailQueue.delete(key);
  if (!document.querySelector(`img[data-thumbnail="${key}"]`)) {
    void queueThumbnail();
    return;
  }
  const version = folderVersion;
  thumbnailLoading = true;
  let image: string | null = null;
  try {
    image = convertFileSrc(await invoke<string>("thumbnail", request));
  } catch {
    // A thumbnail failure does not prevent editing or exporting the clip.
  } finally {
    if (version === folderVersion) {
      thumbnails.set(key, image);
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
  if (clip.capturedAt) dates.title = clip.capturedAt;
  info.append(title, dates);
  if (full) {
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
    : "フォルダを選択すると、ここに動画が表示されます。";
  clearThumbnails(ui.clips);
  for (const clip of clips.values()) {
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
      invalidate(true);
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

function reorder(from: number, to: number): void {
  if (busy || from === to) return;
  order = moveClip(order, from, to);
  manuallyOrdered = true;
  invalidate();
  renderOrder();
  ui.order.querySelector<HTMLElement>(`[data-clip="${from}"]`)?.focus();
}

function renderOrder(): void {
  ui.orderEmpty.hidden = order.length > 0;
  ui.reorderHint.hidden = order.length < 2;
  clearThumbnails(ui.order);
  for (const [index, clip] of selectedClips().entries()) {
    const card = document.createElement("li");
    card.className = "order-card";
    card.dataset.clip = String(clip.id);
    card.tabIndex = 0;
    card.draggable = true;
    card.title = clip.relativePath;
    card.setAttribute("aria-current", clip.id === activeId ? "true" : "false");
    const number = document.createElement("span");
    number.className = "order-number";
    number.textContent = String(index + 1);
    card.append(number, thumbnail(clip), clipDetails(clip, false));
    card.addEventListener("click", () => {
      if (!busy) selectClip(clip.id);
    });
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
    card.addEventListener("dragstart", (event) => {
      if (busy || !event.dataTransfer) {
        event.preventDefault();
        return;
      }
      draggedClip = clip.id;
      event.dataTransfer.effectAllowed = "move";
      event.dataTransfer.setData("text/plain", String(clip.id));
      card.classList.add("dragging");
    });
    card.addEventListener("dragover", (event) => {
      if (!busy && draggedClip !== null && draggedClip !== clip.id) {
        event.preventDefault();
        if (event.dataTransfer) event.dataTransfer.dropEffect = "move";
        card.classList.add("drop-target");
      }
    });
    card.addEventListener("dragleave", () => card.classList.remove("drop-target"));
    card.addEventListener("drop", (event) => {
      event.preventDefault();
      card.classList.remove("drop-target");
      if (draggedClip !== null) reorder(draggedClip, clip.id);
      draggedClip = null;
    });
    card.addEventListener("dragend", () => {
      draggedClip = null;
      card.classList.remove("dragging");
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

function kindLabel(kind: Exclusion["kind"]): string {
  return kind === "cap" ? "キャップ候補" : "手動追加";
}

function rangeStyle(node: HTMLElement, range: Range, duration: number): void {
  node.style.left = percent(range.start, duration);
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
    ...ranges.map((range, index) => new Option(rangeTitle(range), String(index))),
  );
  ui.rangePicker.value = activeRange < 0 ? "" : String(activeRange);
  ui.editorNote.textContent =
    clip && !order.includes(clip.id) ? "この動画を結合対象にすると編集できます。" : "";
  for (const [index, range] of ranges.entries()) {
    if (!clip) break;
    const item = document.createElement("div");
    item.className = `exclusion ${range.kind}`;
    item.classList.toggle("selected", index === activeRange);
    item.dataset.range = String(index);
    rangeStyle(item, range, clip.duration);
    const button = document.createElement("button");
    button.type = "button";
    const label = kindLabel(range.kind);
    button.title = rangeTitle(range);
    button.setAttribute("aria-label", button.title);
    button.setAttribute("aria-pressed", index === activeRange ? "true" : "false");
    const name = document.createElement("span");
    name.textContent = label;
    button.append(name);
    button.addEventListener("click", () => {
      if (busy) return;
      activeRange = index;
      seekTo(range.start);
      renderRanges();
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
}

function renderRangeInputs(): void {
  const range = activeExclusions()[activeRange];
  ui.rangeControls.hidden = range === undefined;
  if (!range) return;
  ui.rangeKind.textContent = kindLabel(range.kind);
  ui.rangeKind.className = `range-kind ${range.kind}`;
  ui.rangeStart.value = String(Number(range.start.toFixed(3)));
  ui.rangeEnd.value = String(Number(range.end.toFixed(3)));
  ui.rangeReason.hidden = range.kind !== "manual";
  ui.rangeReason.value = range.reason ?? "";
}

function rangeTitle(range: Exclusion): string {
  return `${kindLabel(range.kind)} ${formatTime(range.start, true)} – ${formatTime(range.end, true)}`;
}

function editRange(index: number, edge: "start" | "end", time: number): Exclusion | undefined {
  const clip = activeClip();
  const range = activeExclusions()[index];
  if (!clip || !range) return undefined;
  const resized = resizeRange(range, edge, time, clip.duration);
  if (resized.start !== range.start || resized.end !== range.end) {
    Object.assign(range, resized);
    invalidate();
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
  for (const input of [ui.play, ui.seek, ui.back, ui.forward, ui.volume])
    input.disabled = !mediaReady;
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
    const path = await invoke<string>("preview_path", { id: clip.id, proxy });
    if (version === previewVersion) ui.player.src = convertFileSrc(path);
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
  ui.player.volume = ui.volume.valueAsNumber;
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
ui.back.addEventListener("click", () => seekTo(currentTime() - 10));
ui.forward.addEventListener("click", () => seekTo(currentTime() + 10));
ui.volume.addEventListener("input", () => {
  ui.player.volume = ui.volume.valueAsNumber;
});

ui.chooseFolder.addEventListener("click", () => {
  void run("動画一覧を読み込んでいます…", async () => {
    const next = await invoke<Folder | null>("open_folder");
    if (!next) {
      status();
      return;
    }
    folder = next;
    folderVersion++;
    thumbnailObserver.disconnect();
    thumbnails.clear();
    thumbnailQueue.clear();
    clips = new Map(next.clips.map((clip) => [clip.id, clip]));
    order = [];
    manuallyOrdered = false;
    exclusions = new Map();
    customName = false;
    invalidate(true);
    ui.folderInfo.hidden = false;
    ui.folderName.textContent = next.root.split("/").filter(Boolean).at(-1) ?? next.root;
    ui.folderName.title = next.root;
    renderLibrary();
    renderOrder();
    selectClip(next.clips[0]?.id ?? null, true);
    status(next.warnings.join("\n"), next.warnings.length > 0);
  });
});

ui.scan.addEventListener("click", () => {
  void run("", async () => {
    invalidate();
    status();
    const label = "レンズキャップ区間をスキャン中";
    showProgress(label);
    const scan = await invokeWithProgress<Scan, ScanProgress>(
      "scan_caps",
      { ids: order },
      (update) => {
        showProgress(
          label,
          measuredPercent(update.scanned, update.total),
          `${update.index} / ${update.count} 本目：${update.name}（${progressTime(update.processed, update.duration)}）`,
        );
      },
    );
    let count = 0;
    const errors: string[] = [];
    for (const outcome of scan.clips) {
      if (outcome.error) {
        const clip = clips.get(outcome.id);
        errors.push(`${clip?.relativePath ?? outcome.id}　${outcome.error}`);
        continue;
      }
      const existing = rangesFor(outcome.id).filter((range) => range.kind === "manual");
      exclusions.set(outcome.id, [
        ...outcome.ranges.map((range): Exclusion => ({ ...range, kind: "cap" })),
        ...existing,
      ]);
      count += outcome.ranges.length;
    }
    activeRange = -1;
    renderRanges();
    const summary = `${count}件のキャップ候補を検出しました。`;
    if (errors.length) {
      ui.progress.hidden = true;
      status([summary, ...errors].join("\n"), true);
    } else {
      showProgress(summary, 100);
    }
  });
});

ui.addRange.addEventListener("click", () => {
  const clip = activeClip();
  if (!clip || !order.includes(clip.id)) return;
  const range: Exclusion = { ...addRange(currentTime(), clip.duration), kind: "manual" };
  const next = [...activeExclusions(), range];
  exclusions.set(clip.id, next);
  activeRange = next.length - 1;
  revealTimelineTime(range.start, clip.duration);
  invalidate();
  renderRanges();
  ui.rangeStart.focus({ preventScroll: true });
});
ui.rangePicker.addEventListener("change", () => {
  const index = Number(ui.rangePicker.value);
  const range = activeExclusions()[index];
  const clip = activeClip();
  if (!clip || !range || busy) return;
  activeRange = index;
  seekTo(range.start);
  revealTimelineTime(range.start, clip.duration);
  renderRanges();
});
ui.rangeReason.addEventListener("input", () => {
  const range = activeExclusions()[activeRange];
  if (!range || range.kind !== "manual" || busy) return;
  const reason = ui.rangeReason.value.trim();
  if (reason) range.reason = reason;
  else delete range.reason;
  invalidate();
});
ui.removeRange.addEventListener("click", () => {
  if (activeId === null || activeRange < 0) return;
  exclusions.set(
    activeId,
    activeExclusions().filter((_, index) => index !== activeRange),
  );
  activeRange = -1;
  invalidate();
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
    invalidate();
    const next = await invoke<Applied>("apply_edits", {
      clips: order.map((id) => ({ id, exclusions: rangesFor(id) })),
    });
    applied = next;
    if (!customName) ui.outputName.value = next.suggestedName;
    status();
  });
});

ui.outputName.addEventListener("input", () => {
  customName = true;
});
ui.export.addEventListener("click", () => {
  const plan = applied;
  if (!plan) return;
  void run("", async () => {
    destination = plan.root;
    const initialName = customName
      ? ui.outputName.value
      : await invoke<string>("suggest_name", { directory: destination });
    if (!customName) ui.outputName.value = initialName;
    ui.saveDirectory.value = destination;
    ui.saveName.value = initialName;
    saveNameEdited = customName;
    saveError();
    ui.save.showModal();
  }).then(() => {
    if (ui.save.open) {
      ui.saveName.focus();
      ui.saveName.select();
    }
  });
});
ui.saveName.addEventListener("input", () => {
  saveNameEdited = true;
});
ui.cancelSave.addEventListener("click", () => ui.save.close());
ui.save.addEventListener("cancel", (event) => {
  if (busy) event.preventDefault();
});
ui.chooseDestination.addEventListener("click", () => {
  void run(
    "",
    async () => {
      const next = await invoke<string | null>("pick_destination", { directory: destination });
      if (!next) return;
      const name = saveNameEdited
        ? ui.saveName.value
        : await invoke<string>("suggest_name", { directory: next });
      destination = next;
      ui.saveDirectory.value = next;
      ui.saveName.value = name;
      saveError();
    },
    saveError,
  );
});

function fillList(list: HTMLUListElement, items: string[]): void {
  list.replaceChildren();
  for (const item of items) {
    const row = document.createElement("li");
    row.textContent = item;
    list.append(row);
  }
}

function confirm(
  title: string,
  message: string,
  action: string,
  changes: string[] = [],
): Promise<boolean> {
  ui.confirmHeading.textContent = title;
  ui.confirmMessage.textContent = message;
  ui.confirmAction.textContent = action;
  fillList(ui.confirmChanges, changes);
  ui.confirmChanges.hidden = changes.length === 0;
  ui.confirm.returnValue = "";
  ui.confirm.showModal();
  return new Promise((resolve) =>
    ui.confirm.addEventListener("close", () => resolve(ui.confirm.returnValue === "confirm"), {
      once: true,
    }),
  );
}

function approveReencode(reencode: Reencode): Promise<boolean> {
  return confirmExport("再エンコードの確認待ちです。", () =>
    confirm("再エンコードの確認", reencode.reason, "承認して書き出す", reencode.changes),
  );
}

async function exportVideo(overwrite: boolean, reencode: boolean): Promise<ExportResult> {
  status();
  showProgress("書き出しを準備中");
  return invokeWithProgress<ExportResult, ExportProgress>(
    "export_video",
    { overwrite, reencode },
    (update) => {
      switch (update.stage) {
        case "preparing":
          showProgress("書き出しを準備中");
          break;
        case "concat":
        case "encode":
          showProgress(
            update.stage === "concat" ? "動画を連結中" : "エンコード中",
            measuredPercent(update.processed, update.duration),
            progressTime(update.processed, update.duration),
          );
          break;
        case "verify":
          showProgress("出力を検証中");
          break;
        case "save":
          showProgress("出力を保存中");
      }
    },
  );
}

async function confirmExport(message: string, approve: () => Promise<boolean>): Promise<boolean> {
  ui.progress.hidden = true;
  status(message);
  const approved = await approve();
  if (!approved) status("書き出しを取り消しました。");
  return approved;
}

function formatRecord(record: string): string {
  try {
    const data: unknown = JSON.parse(record);
    return JSON.stringify(data, null, 2);
  } catch {
    return record;
  }
}

function removeMovedClips(ids: number[]): void {
  const moved = new Set(ids);
  for (const id of moved) {
    clips.delete(id);
    exclusions.delete(id);
  }
  order = order.filter((id) => !moved.has(id));
  if (!order.length) manuallyOrdered = false;
  invalidate(true);
  renderLibrary();
  renderOrder();
  if (activeId !== null && moved.has(activeId)) {
    selectClip(order[0] ?? clips.keys().next().value ?? null);
  }
}

function resultError(message = ""): void {
  ui.resultError.textContent = message;
  ui.resultError.hidden = !message;
}

async function showExportResult(result: SavedExport): Promise<void> {
  ui.resultPath.textContent = result.path;
  ui.record.textContent = formatRecord(result.record);
  ui.resultCount.textContent = `対象の元動画：${result.sources.length}件`;
  fillList(ui.resultFiles, result.sources);
  ui.resultSources.hidden = false;
  ui.resultTrashReport.hidden = true;
  ui.keepSources.textContent = "元動画を残す";
  ui.keepSources.disabled = false;
  ui.openResult.disabled = false;
  ui.trashSources.hidden = false;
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
          removeMovedClips(movedIds);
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
        ui.keepSources.textContent = "閉じる";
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
}

ui.saveForm.addEventListener("submit", (event) => {
  event.preventDefault();
  saveError();
  void run(
    "",
    async () => {
      if (!applied) return;
      const name = ui.saveName.value;
      status();
      showProgress("書き出しを準備中");
      const plan = await invoke<ExportPlan>("prepare_export", { directory: destination, name });
      if (
        plan.overwrite &&
        !(await confirmExport("上書きの確認待ちです。", () =>
          confirm("既存の出力を上書きしますか？", plan.path, "上書きする"),
        ))
      )
        return;
      if (plan.reencode && !(await approveReencode(plan.reencode))) return;
      ui.save.close();
      ui.player.pause();
      const overwrite = plan.overwrite;
      let result = await exportVideo(overwrite, plan.reencode !== null);
      if ("retry" in result) {
        if (!(await approveReencode(result.retry))) return;
        result = await exportVideo(overwrite, true);
      }
      if ("retry" in result) throw new Error("書き出しを完了できませんでした。");
      showProgress("書き出しました。", 100, result.path);
      await showExportResult(result);
    },
    (error) => {
      if (ui.save.open) saveError(error);
      else status(error, true);
    },
  );
});

renderTransport();
renderButtons();
