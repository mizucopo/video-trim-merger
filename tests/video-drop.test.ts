// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { emit, TauriEvent } from "@tauri-apps/api/event";
import { clearMocks, mockConvertFileSrc, mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { Clip } from "../src/lib/edits";
import { mockDialogs } from "./dialogs";

const page = readFileSync("index.html", "utf8");
const position = { x: 200, y: 320 };
const paths = ["/a/clip.mp4", "/b/clip.mp4"];
const clip = (id: number, relativePath: string): Clip => ({
  id,
  relativePath,
  name: "clip.mp4",
  duration: 20,
  width: 160,
  height: 90,
  captureDay: null,
  capturedAt: null,
});
const additions = [clip(5, "別フォルダ/a/clip.mp4"), clip(6, "別フォルダ/b/clip.mp4")];
type DropResult = { clips: typeof additions; failures: { name: string; reason: string }[] };
const add = vi.fn<(args: unknown) => DropResult>(() => ({ clips: additions, failures: [] }));
const preview = vi.fn<(args: unknown) => string>(() => "/preview.mp4");
const apply = vi.fn<(args: unknown) => number>(() => 37);
const refresh = vi.fn(() => ({ clips: additions, warnings: [] as string[] }));
const prepare = vi.fn<(args: unknown) => { reencode: null }>(() => ({ reencode: null }));
const hit = vi.fn<() => Element | null>();

function find<T extends HTMLElement = HTMLElement>(selector: string): T {
  const node = document.querySelector<T>(selector);
  if (!node) throw new Error(`Missing ${selector}`);
  return node;
}

beforeEach(async () => {
  vi.resetModules();
  vi.clearAllMocks();
  document.body.innerHTML = new DOMParser().parseFromString(page, "text/html").body.innerHTML;
  mockDialogs();
  vi.stubGlobal(
    "IntersectionObserver",
    class {
      observe(): void {}
      unobserve(): void {}
      disconnect(): void {}
    },
  );
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
  vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => {});
  document.elementFromPoint = hit;
  hit.mockReturnValue(find("#library-body"));
  mockWindows("main");
  mockConvertFileSrc("macos");
  mockIPC(
    (command, args) => {
      switch (command) {
        case "open_folder":
          return {
            root: "/source",
            warnings: [],
            clips: [clip(0, "clip.mp4"), clip(1, "sub/clip.mp4")],
          };
        case "add_dropped_videos":
          return add(args);
        case "preview_path":
          return preview(args);
        case "apply_edits":
          return apply(args);
        case "refresh_after_export":
          return refresh();
        case "prepare_export":
          return prepare(args);
        case "export_video":
          return {
            path: "/a/merged.mp4",
            videoProcessing: "映像は無劣化コピーしました。",
            record: "{}",
            sources: paths,
            postExportActions: false,
          };
        case "gpu_status":
          return { available: false, message: "" };
        default:
          return null;
      }
    },
    { shouldMockEvents: true },
  );
  await import("../src/main");
});

afterEach(() => {
  window.dispatchEvent(new Event("pagehide"));
  clearMocks();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  Reflect.deleteProperty(document, "elementFromPoint");
});

async function openFolder(): Promise<void> {
  const choose = find<HTMLButtonElement>("#choose-folder");
  choose.click();
  await vi.waitFor(() => expect(choose.disabled).toBe(false));
}

it("only offers a drop over the library and clears it on exit, cancellation and drop", async () => {
  const hint = find("#drop-hint");
  vi.spyOn(navigator, "platform", "get").mockReturnValue("Win32");
  vi.stubGlobal("devicePixelRatio", 2);
  hit.mockReturnValue(find("#library-empty"));
  await emit(TauriEvent.DRAG_ENTER, { paths, position });
  expect(hit).toHaveBeenLastCalledWith(100, 160);
  expect(hint.hidden).toBe(false);
  hit.mockReturnValue(find("#player"));
  await emit(TauriEvent.DRAG_OVER, { position });
  expect(hint.hidden).toBe(true);
  hit.mockReturnValue(find("#library-body"));
  await emit(TauriEvent.DRAG_OVER, { position });
  expect(hint.hidden).toBe(false);
  await emit(TauriEvent.DRAG_LEAVE);
  expect(hint.hidden).toBe(true);
  await emit(TauriEvent.DRAG_ENTER, { paths, position });
  hit.mockReturnValue(find("#order"));
  await emit(TauriEvent.DRAG_DROP, { paths, position });
  expect(hint.hidden).toBe(true);
  expect(add).not.toHaveBeenCalled();
});

it("previews, trims and exports a batch dropped before choosing a folder", async () => {
  await emit(TauriEvent.DRAG_DROP, { paths, position });
  await vi.waitFor(() => expect(find<HTMLInputElement>(".clip-row input").disabled).toBe(false));
  expect(document.querySelectorAll(".clip-row")).toHaveLength(2);
  expect(find<HTMLButtonElement>("#refresh-folder").disabled).toBe(true);
  expect(add).toHaveBeenCalledWith({ paths, tools: { ffmpeg: "", ffprobe: "" } });
  expect(preview).toHaveBeenCalledWith({ id: 5, proxy: false, tools: { ffmpeg: "", ffprobe: "" } });
  expect(find("#library-empty").hidden).toBe(true);
  expect(find("#status").hidden).toBe(true);
  expect(find("#export-hint").hidden).toBe(true);
  expect(document.querySelector("dialog[open], #clips input:checked")).toBeNull();

  for (const check of document.querySelectorAll<HTMLInputElement>("#clips input")) check.click();
  find("#add-range").click();
  find("#apply-edits").click();
  await vi.waitFor(() => expect(find("#apply-state").textContent).toContain("除外適用済み"));
  const clips = [
    { id: 5, exclusions: [{ kind: "manual", start: 0, end: 3 }] },
    { id: 6, exclusions: [] },
  ];
  expect(apply).toHaveBeenCalledWith({ clips });
  find("#export").click();
  await vi.waitFor(() => expect(find("#result-path").textContent).toBe("/a/merged.mp4"));
  expect(prepare).toHaveBeenCalledWith(expect.objectContaining({ clips }));
  refresh.mockReturnValueOnce({ clips: additions.slice(0, 1), warnings: [] });
  find("#keep-sources").click();
  await vi.waitFor(() => expect(find<HTMLButtonElement>("#export").disabled).toBe(false));
  expect(refresh).toHaveBeenCalledOnce();
  expect(find<HTMLButtonElement>("#refresh-folder").disabled).toBe(true);
  expect(document.querySelectorAll(".clip-row")).toHaveLength(1);
  expect(find(".order-card").dataset.clip).toBe("5");
  expect(find("#apply-state").textContent).toBe("除外適用済み");
});

it("offers the shared preview speed options and keeps playback position, state and speed across clips", async () => {
  const speed = find<HTMLSelectElement>("#speed");
  const player = find<HTMLVideoElement>("#player");
  expect(speed.disabled).toBe(true);
  expect(speed.value).toBe("1");
  expect([...speed.options].map(({ value }) => Number(value))).toEqual([
    0.25, 0.5, 0.75, 1, 1.25, 1.5, 1.75, 2, 3, 4,
  ]);
  await emit(TauriEvent.DRAG_DROP, { paths, position });
  await vi.waitFor(() => expect(player.hasAttribute("src")).toBe(true));
  player.dispatchEvent(new Event("loadedmetadata"));
  expect(speed.disabled).toBe(false);
  player.currentTime = 3;
  const pause = vi.spyOn(player, "pause");
  pause.mockClear();
  const play = vi.spyOn(player, "play").mockResolvedValue();
  for (const rate of ["0.25", "1.75", "4"]) {
    speed.value = rate;
    speed.dispatchEvent(new Event("change", { bubbles: true }));
    expect(player.playbackRate).toBe(Number(rate));
    expect(player.currentTime).toBe(3);
    expect(pause).not.toHaveBeenCalled();
    expect(play).not.toHaveBeenCalled();
    expect(player.paused).toBe(true);
  }
  vi.spyOn(player, "paused", "get").mockReturnValue(false);
  speed.value = "1.75";
  speed.dispatchEvent(new Event("change", { bubbles: true }));
  expect(player.currentTime).toBe(3);
  expect(player.paused).toBe(false);
  expect(pause).not.toHaveBeenCalled();
  expect(play).not.toHaveBeenCalled();
  const other = find<HTMLButtonElement>('button[data-clip="6"]');
  other.click();
  await vi.waitFor(() =>
    expect(preview).toHaveBeenLastCalledWith(expect.objectContaining({ id: 6 })),
  );
  player.playbackRate = 1;
  player.dispatchEvent(new Event("loadedmetadata"));
  expect(speed.value).toBe("1.75");
  expect(player.playbackRate).toBe(1.75);
});

it("enables volume after a single drop loads and keeps it across clip changes", async () => {
  const volume = find<HTMLInputElement>(".gui-volume-slider");
  const mute = find<HTMLButtonElement>(".gui-volume button");
  const player = find<HTMLVideoElement>("#player");
  expect(volume.disabled && mute.disabled).toBe(true);
  add.mockReturnValueOnce({ clips: additions.slice(0, 1), failures: [] });
  await emit(TauriEvent.DRAG_DROP, { paths: paths.slice(0, 1), position });
  await vi.waitFor(() => expect(player.hasAttribute("src")).toBe(true));
  expect(document.querySelectorAll(".clip-row")).toHaveLength(1);
  player.dispatchEvent(new Event("loadedmetadata"));
  expect(volume.disabled || mute.disabled).toBe(false);
  volume.value = "37";
  volume.dispatchEvent(new Event("input"));
  mute.click();
  expect(player.muted).toBe(true);
  expect(volume.value).toBe("0");
  await openFolder();
  expect(volume.disabled && mute.disabled).toBe(true);
  player.dispatchEvent(new Event("loadedmetadata"));
  mute.click();
  expect(player.muted).toBe(false);
  expect(player.volume).toBe(0.37);
  expect(volume.value).toBe("37");
});

it("shows the filename and command error in a dismissible notice", async () => {
  add.mockImplementationOnce(() => {
    throw new Error("読み込み権限がありません。");
  });
  await emit(TauriEvent.DRAG_DROP, { paths: ["C:\\videos\\旅行.mp4"], position });
  await vi.waitFor(() => expect(find(".gui-notice[open]").textContent).toContain("旅行.mp4"));
  expect(find(".gui-message").textContent).toContain("読み込み権限がありません。");
  expect(find("#status").hidden).toBe(true);
  const close = find(".gui-notice .gui-button");
  expect(close.textContent).toBe("OK");
  close.click();
  expect(document.querySelector("dialog[open], .clip-row")).toBeNull();
});

it("reports only failed files and preserves additions and existing edits after Esc", async () => {
  await openFolder();
  const selected = [...document.querySelectorAll<HTMLInputElement>("#clips input")];
  for (const check of selected) check.click();
  find(".order-card").dispatchEvent(
    new KeyboardEvent("keydown", { key: "ArrowRight", altKey: true }),
  );
  find("#add-range").click();
  const reason = find<HTMLInputElement>("#range-reason");
  reason.value = "カット";
  reason.dispatchEvent(new Event("input"));
  const player = find<HTMLVideoElement>("#player");
  player.currentTime = 8;
  const mixed = [...paths, "/b/notes.txt", "/b/broken.mp4"];
  add.mockReturnValueOnce({
    clips: additions,
    failures: [
      { name: "notes.txt", reason: "非対応の形式です。" },
      { name: "broken.mp4", reason: "動画を読み込めません。" },
    ],
  });
  hit.mockReturnValue(find(".clip-row strong"));
  await emit(TauriEvent.DRAG_ENTER, { paths: mixed, position });
  await emit(TauriEvent.DRAG_DROP, { paths: mixed, position });
  expect(find("#drop-hint").hidden).toBe(true);
  await vi.waitFor(() => expect(document.querySelectorAll(".gui-notice[open]")).toHaveLength(1));
  expect(add).toHaveBeenCalledWith({ paths: mixed, tools: { ffmpeg: "", ffprobe: "" } });
  const message = find(".gui-notice .gui-message").textContent;
  expect(message).toMatch(/notes\.txt.*非対応の形式/);
  expect(message).toMatch(/broken\.mp4.*動画を読み込めません/);
  expect(message).not.toContain("clip.mp4");
  expect(find("#status").hidden).toBe(true);
  await emit(TauriEvent.DRAG_DROP, { paths, position });
  expect(add).toHaveBeenCalledOnce();
  find(".gui-notice .gui-button").dispatchEvent(
    new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
  );
  expect(document.querySelector("dialog[open]")).toBeNull();
  expect(document.querySelectorAll(".clip-row")).toHaveLength(4);
  expect(selected.every((check) => check.isConnected && check.checked)).toBe(true);
  expect(document.querySelectorAll("#clips input:checked")).toHaveLength(2);
  expect(find(".order-card").dataset.clip).toBe("1");
  expect(player.currentTime).toBe(8);
  expect(preview).toHaveBeenCalledOnce();
  expect(find("#apply-state").textContent).toBe("除外未適用");
  expect(reason.value).toBe("カット");

  find("#apply-edits").click();
  await vi.waitFor(() => expect(find("#apply-state").textContent).toContain("除外適用済み"));
  expect(apply).toHaveBeenCalledWith({
    clips: [
      { id: 1, exclusions: [] },
      { id: 0, exclusions: [{ kind: "manual", start: 0, end: 3, reason: "カット" }] },
    ],
  });
  const applied = find("#apply-state").textContent;
  add.mockReturnValueOnce({ clips: [], failures: [] });
  await emit(TauriEvent.DRAG_DROP, { paths, position });
  await vi.waitFor(() => expect(find<HTMLButtonElement>("#choose-folder").disabled).toBe(false));
  expect(find("#apply-state").textContent).toBe(applied);
  expect(find("#status").hidden).toBe(true);
  expect(document.querySelector("dialog[open]")).toBeNull();
  find(".clip-row:last-child input").click();
  find(".clip-row:last-child button").click();
  expect(find("#preview-name").textContent).toBe("別フォルダ/b/clip.mp4");
  expect(preview).toHaveBeenLastCalledWith({
    id: 6,
    proxy: false,
    tools: { ffmpeg: "", ffprobe: "" },
  });
  expect(find(".order-card:last-child").dataset.clip).toBe("6");
});

function hover(part: Element): void {
  part.dispatchEvent(new PointerEvent("pointermove", { bubbles: true, movementX: 3 }));
}

it("shows only the full filename over every part of a card and keeps library titles", async () => {
  const name = "春の旅行  風景と街並み " + "abcdefghij".repeat(8) + ".mp4";
  const video = { ...clip(7, "撮影分/" + name), name, capturedAt: "2026-12-21T13:45:00Z" };
  add.mockReturnValueOnce({ clips: [video, ...additions], failures: [] });
  await emit(TauriEvent.DRAG_DROP, { paths, position });
  await vi.waitFor(() => expect(find<HTMLInputElement>(".clip-row input").disabled).toBe(false));
  for (const check of document.querySelectorAll<HTMLInputElement>("#clips input")) check.click();
  expect(find(".clip-target").title).toBe(video.relativePath);
  expect(find(".clip-target small").title).toBe(video.capturedAt);
  expect(document.querySelector("#order [title]")).toBeNull();

  const first = find(".order-card");
  const tip = find(".order-tip[role=tooltip]");
  expect(tip.hidden).toBe(true);
  for (const part of [first, ...first.querySelectorAll("*")]) {
    hover(part);
    expect(tip.hidden).toBe(false);
    expect(tip.textContent).toBe(name);
    expect(first.getAttribute("aria-describedby")).toBe(tip.id);
    first.dispatchEvent(new PointerEvent("pointerleave"));
    expect(tip.hidden).toBe(true);
    expect(first.hasAttribute("aria-describedby")).toBe(false);
  }
  hover(first);
  find("#order").dispatchEvent(new Event("scroll"));
  expect(tip.hidden).toBe(true);
  const last = find(".order-card:last-child");
  last.dispatchEvent(new PointerEvent("pointermove"));
  expect(tip.hidden).toBe(true);
  hover(last);
  expect(tip.textContent).toBe("clip.mp4");
  find(".clip-row input").click();
  expect(tip.hidden).toBe(true);
});

it("keeps the focused filename inside the viewport and follows keyboard reordering", async () => {
  await openFolder();
  for (const check of document.querySelectorAll<HTMLInputElement>("#clips input")) check.click();
  const tip = find(".order-tip");
  const card = find(".order-card");
  vi.spyOn(tip, "offsetWidth", "get").mockReturnValue(280);
  vi.spyOn(tip, "offsetHeight", "get").mockReturnValue(80);
  vi.spyOn(card, "getBoundingClientRect").mockReturnValue(
    new DOMRect(innerWidth - 90, innerHeight - 60, 180, 60),
  );
  card.focus();
  expect(tip.hidden).toBe(false);
  expect(parseFloat(tip.style.left) + 280).toBeLessThan(innerWidth);
  expect(parseFloat(tip.style.top) + 80).toBeLessThan(innerHeight - 60);
  vi.spyOn(find("#order"), "getBoundingClientRect").mockReturnValue(
    new DOMRect(0, innerHeight - 60, innerWidth, 60),
  );
  find("#order").dispatchEvent(new Event("scroll"));
  find(".order-card:last-child").dispatchEvent(new PointerEvent("pointermove"));
  expect(card.getAttribute("aria-describedby")).toBe(tip.id);
  card.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", altKey: true }));
  const moved = find(".order-card:last-child");
  expect(moved.dataset.clip).toBe("0");
  expect(document.activeElement).toBe(moved);
  expect(moved.getAttribute("aria-describedby")).toBe(tip.id);
  expect(parseFloat(tip.style.left)).toBeGreaterThan(0);
  expect(parseFloat(tip.style.top)).toBeGreaterThan(0);
  moved.blur();
  expect(tip.hidden).toBe(true);
});

it("repositions the focused filename when selecting a clip collapses the range editor", async () => {
  await openFolder();
  for (const check of document.querySelectorAll<HTMLInputElement>("#clips input")) check.click();
  find("#add-range").click();
  const controls = find("#range-controls");
  expect(controls.hidden).toBe(false);
  const card = find(".order-card:last-child");
  vi.spyOn(card, "getBoundingClientRect").mockImplementation(
    () => new DOMRect(250, controls.hidden ? 420 : 510, 180, 60),
  );
  card.focus();
  const tip = find(".order-tip");
  const top = parseFloat(tip.style.top);
  card.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter" }));
  expect(controls.hidden).toBe(true);
  expect(tip.hidden).toBe(false);
  expect(parseFloat(tip.style.top)).toBe(top - 90);
});

it("keeps card drag reordering separate from file drops and handles pointer cancellation", async () => {
  await openFolder();
  for (const check of document.querySelectorAll<HTMLInputElement>("#clips input")) check.click();
  const first = find(".order-card");
  first.setPointerCapture = vi.fn();
  hit.mockReturnValue(find(".order-card:last-child strong"));
  const pointer = (type: string, clientX: number) =>
    first.dispatchEvent(
      new PointerEvent(type, {
        isPrimary: true,
        pointerId: 2,
        clientX,
        buttons: type === "pointermove" ? 1 : 0,
      }),
    );
  const tip = find(".order-tip");
  hover(first);
  expect(tip.hidden).toBe(false);
  pointer("pointerdown", 10);
  expect(tip.hidden).toBe(true);
  pointer("pointermove", 200);
  expect(tip.hidden).toBe(true);
  expect(find(".drop-target").dataset.clip).toBe("1");
  expect(find("#drop-hint").hidden).toBe(true);
  pointer("pointercancel", 200);
  expect(document.querySelector(".drop-target, .dragging")).toBeNull();
  expect(find(".order-card")).toBe(first);
  pointer("pointerdown", 10);
  pointer("pointermove", 200);
  pointer("pointerup", 200);
  expect(tip.hidden).toBe(true);
  expect(find(".order-card").dataset.clip).toBe("1");
  expect(find(".order-card:last-child").dataset.clip).toBe("0");
  expect(add).not.toHaveBeenCalled();
});
