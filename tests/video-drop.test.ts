// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { emit, TauriEvent } from "@tauri-apps/api/event";
import { clearMocks, mockConvertFileSrc, mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const page = readFileSync("index.html", "utf8");
const position = { x: 200, y: 320 };
const paths = ["/a/clip.mp4", "/b/clip.mp4", "/b/notes.txt"];
const clip = (id: number, relativePath: string) => ({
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
const add = vi.fn<(args: unknown) => typeof additions>(() => additions);
const preview = vi.fn<(args: unknown) => string>(() => "/preview.mp4");
const apply = vi.fn<(args: unknown) => number>(() => 37);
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

it("only offers a drop over the open library and clears it on exit, cancellation and drop", async () => {
  const hint = find("#drop-hint");
  await emit(TauriEvent.DRAG_DROP, { paths, position });
  expect(add).not.toHaveBeenCalled();
  await openFolder();
  vi.spyOn(navigator, "platform", "get").mockReturnValue("Win32");
  vi.stubGlobal("devicePixelRatio", 2);
  hit.mockReturnValue(find(".clip-row strong"));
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

it("appends unchecked clips without disturbing the active preview, order or edits", async () => {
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
  await emit(TauriEvent.DRAG_ENTER, { paths, position });
  await emit(TauriEvent.DRAG_DROP, { paths, position });
  expect(find("#drop-hint").hidden).toBe(true);
  await vi.waitFor(() => expect(document.querySelectorAll(".clip-row")).toHaveLength(4));
  expect(add).toHaveBeenCalledWith({ paths });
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
  add.mockReturnValueOnce([]);
  await emit(TauriEvent.DRAG_DROP, { paths, position });
  await vi.waitFor(() => expect(find<HTMLButtonElement>("#choose-folder").disabled).toBe(false));
  expect(find("#apply-state").textContent).toBe(applied);
  find(".clip-row:last-child input").click();
  find(".clip-row:last-child button").click();
  expect(find("#preview-name").textContent).toBe("別フォルダ/b/clip.mp4");
  expect(preview).toHaveBeenLastCalledWith({ id: 6, proxy: false });
  expect(find(".order-card:last-child").dataset.clip).toBe("6");
});

it("keeps card drag reordering separate from file drops and handles pointer cancellation", async () => {
  await openFolder();
  for (const check of document.querySelectorAll<HTMLInputElement>("#clips input")) check.click();
  const first = find(".order-card");
  first.setPointerCapture = vi.fn();
  hit.mockReturnValue(find(".order-card:last-child strong"));
  const pointer = (type: string, clientX: number) =>
    first.dispatchEvent(new PointerEvent(type, { isPrimary: true, pointerId: 2, clientX }));
  pointer("pointerdown", 10);
  pointer("pointermove", 200);
  expect(find(".drop-target").dataset.clip).toBe("1");
  expect(find("#drop-hint").hidden).toBe(true);
  pointer("pointercancel", 200);
  expect(document.querySelector(".drop-target, .dragging")).toBeNull();
  expect(find(".order-card")).toBe(first);
  pointer("pointerdown", 10);
  pointer("pointermove", 200);
  pointer("pointerup", 200);
  expect(find(".order-card").dataset.clip).toBe("1");
  expect(find(".order-card:last-child").dataset.clip).toBe("0");
  expect(add).not.toHaveBeenCalled();
});
