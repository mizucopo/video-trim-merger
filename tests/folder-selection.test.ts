// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mockDialogs } from "./dialogs";

const invoke = vi.hoisted(() => vi.fn<(command: string) => Promise<unknown>>());
vi.mock("@tauri-apps/api/core", () => ({
  invoke,
  convertFileSrc: (path: string) => path,
  Channel: class {},
}));

function find<T extends HTMLElement = HTMLElement>(selector: string): T {
  const node = document.querySelector<T>(selector);
  if (!node) throw new Error(`Missing ${selector}`);
  return node;
}

beforeEach(() => {
  vi.resetModules();
  invoke.mockReset();
  window.localStorage.clear();
  const page = readFileSync("index.html", "utf8");
  document.body.innerHTML = new DOMParser().parseFromString(page, "text/html").body.innerHTML;
  mockDialogs();
  vi.stubGlobal(
    "IntersectionObserver",
    class {
      constructor(
        private notify: (entries: { isIntersecting: boolean; target: Element }[]) => void,
      ) {}
      observe(target: Element): void {
        this.notify([{ isIntersecting: true, target }]);
      }
      unobserve(): void {}
      disconnect(): void {}
    },
  );
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
  vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => {});
});

afterEach(() => {
  window.dispatchEvent(new Event("pagehide"));
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function openFolder(): Promise<void> {
  const chooseFolder = find<HTMLButtonElement>("#choose-folder");
  chooseFolder.click();
  expect(find<HTMLButtonElement>("#refresh-folder").disabled).toBe(true);
  await vi.waitFor(() => expect(chooseFolder.disabled).toBe(false));
}

it("shows the source folder guidance and updates the full path after each selection", async () => {
  const guide = find("#folder-guide");
  const info = find("#folder-info");
  const refresh = find<HTMLButtonElement>(".library .panel-heading button#refresh-folder");
  const firstRoot = "/Volumes/素材/旅行  2026";
  const nextRoot = `C:\\Videos\\${"a".repeat(240)}`;
  invoke
    .mockResolvedValueOnce(null)
    .mockResolvedValueOnce({ available: false, message: "未対応です。" })
    .mockResolvedValueOnce(null)
    .mockResolvedValueOnce({ root: firstRoot, clips: [], warnings: [] })
    .mockResolvedValueOnce({ root: nextRoot, clips: [], warnings: [] })
    .mockResolvedValueOnce(null);

  await import("../src/main");
  expect(refresh.disabled).toBe(true);
  expect(refresh.getAttribute("aria-label")).toBe("動画一覧を更新");
  expect(refresh.title).toBe("動画一覧を更新");
  expect(refresh.textContent.trim()).toBe("");
  expect(guide.textContent?.trim()).toBe(
    "フォルダを選択するか、動画一覧に動画をドロップしてください（サブフォルダも検索）",
  );
  expect(guide.hidden).toBe(false);
  expect(info.hidden).toBe(true);
  await openFolder();
  expect(guide.hidden).toBe(false);
  expect(info.hidden).toBe(true);
  expect(refresh.disabled).toBe(true);

  await openFolder();
  expect(refresh.disabled).toBe(false);
  expect(guide.hidden).toBe(true);
  expect(info.hidden).toBe(false);
  expect(info.querySelector("strong")?.textContent).toBe(firstRoot);
  expect(info.querySelector("small")?.textContent).toBe("サブフォルダを含む");

  await openFolder();
  expect(info.querySelector("strong")?.textContent).toBe(nextRoot);
  await openFolder();
  expect(refresh.disabled).toBe(false);
  expect(info.querySelector("strong")?.textContent).toBe(nextRoot);
  expect(invoke.mock.calls).toEqual([
    ["check_update", { legacySkip: null }],
    ["gpu_status", { tools: { ffmpeg: "", ffprobe: "" } }],
    ...Array.from({ length: 4 }, () => ["open_folder", { tools: { ffmpeg: "", ffprobe: "" } }]),
  ]);
});

const clip = (id: number, name: string) => ({
  id,
  name,
  relativePath: name,
  duration: 10,
  width: 320,
  height: 180,
  captureDay: null,
  capturedAt: null,
});
const folder = { root: "/films", clips: [clip(0, "a.mp4"), clip(1, "b.mp4")], warnings: [] };

async function loadVideos() {
  const rescan = vi.fn(() => folder);
  invoke.mockImplementation(async (command) => {
    switch (command) {
      case "open_folder":
        return folder;
      case "refresh_folder":
        return rescan();
      case "preview_path":
        return "/films/a.mp4";
      case "thumbnail":
        return `/thumb-${rescan.mock.calls.length}.jpg`;
      case "apply_edits":
        return 17;
      case "gpu_status":
        return { available: true };
      default:
        return null;
    }
  });
  await import("../src/main");
  await openFolder();
  const refresh = find<HTMLButtonElement>("#refresh-folder");
  refresh.focus();
  return { refresh, rescan };
}

it("refreshes an unedited folder once without prompting, even when it becomes empty", async () => {
  const { refresh, rescan } = await loadVideos();
  rescan.mockReturnValueOnce({ ...folder, clips: [] });
  refresh.click();
  refresh.click();
  expect(refresh.disabled).toBe(true);
  expect(document.querySelector("dialog[open]")).toBeNull();
  await vi.waitFor(() => expect(refresh.disabled).toBe(false));
  refresh.dispatchEvent(new MouseEvent("click", { detail: 2 }));
  expect(rescan).toHaveBeenCalledOnce();
  expect(find("#folder-path").textContent).toBe(folder.root);
  expect(find("#library-empty").hidden).toBe(false);
  expect(document.querySelector(".clip-row, #player[src]")).toBeNull();
  expect(find("#preview-name").textContent).toBe("");
  expect(document.activeElement).toBe(refresh);
});

it("keeps the order, preview and edits when dismissed or when the folder is inaccessible", async () => {
  const { refresh, rescan } = await loadVideos();
  for (const check of document.querySelectorAll<HTMLInputElement>("#clips input")) check.click();
  find(".order-card").dispatchEvent(
    new KeyboardEvent("keydown", { key: "ArrowRight", altKey: true }),
  );
  find("#add-range").click();
  const player = find<HTMLVideoElement>("#player");
  player.currentTime = 6;
  function expectUnchanged() {
    expect(document.querySelectorAll("#clips input:checked")).toHaveLength(2);
    expect(find(".order-card").dataset.clip).toBe("1");
    expect(find("#apply-state").textContent).toBe("除外未適用");
    expect(find("#range-controls").hidden).toBe(false);
    expect(player.currentTime).toBe(6);
    expect(player.getAttribute("src")).toBe("/films/a.mp4?folder=1");
    expect(document.activeElement).toBe(refresh);
  }

  refresh.focus();
  refresh.click();
  refresh.click();
  expect(document.querySelectorAll(".gui-confirm[open]")).toHaveLength(1);
  expect(find(".gui-confirm .gui-heading").textContent).toBe("動画一覧を更新しますか？");
  expect(find(".gui-confirm .gui-message").textContent).toBe(
    "保存されていない編集内容は失われます。現在のフォルダを再検索します。",
  );
  const cancel = find(".gui-confirm .gui-actions button:first-child");
  expect(cancel.textContent).toBe("キャンセル");
  expect(document.activeElement).toBe(cancel);
  expect(find(".gui-confirm .gui-actions .gui-primary:last-child").textContent).toBe("更新する");
  expect(document.querySelectorAll(".gui-confirm button")).toHaveLength(2);
  cancel.click();
  expectUnchanged();

  refresh.click();
  find(".gui-confirm[open] [autofocus]").dispatchEvent(
    new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
  );
  expect(document.querySelector("dialog[open]")).toBeNull();
  expect(rescan).not.toHaveBeenCalled();
  expectUnchanged();

  rescan.mockImplementationOnce(() => {
    throw new Error("Access denied");
  });
  refresh.click();
  find(".gui-confirm[open] .gui-primary").click();
  await vi.waitFor(() => expect(find(".gui-notice[open]").textContent).toContain("Access denied"));
  expect(rescan).toHaveBeenCalledOnce();
  find(".gui-notice[open] [autofocus]").click();
  await vi.waitFor(expectUnchanged);
});

it("warns about applied exclusions even after deselection and reloads reused IDs on success", async () => {
  window.localStorage.setItem("video-trim-merger.completionSound", "true");
  const { refresh, rescan } = await loadVideos();
  expect(find("#clips img").getAttribute("src")).toBe("/thumb-0.jpg");
  expect(find("#player").getAttribute("src")).toBe("/films/a.mp4?folder=1");
  find("#clips input").click();
  find("#add-range").click();
  find("#apply-edits").click();
  await vi.waitFor(() => expect(find("#apply-state").textContent).toContain("除外適用済み"));
  find("#clips input").click();
  expect(document.querySelector(".order-card")).toBeNull();
  refresh.click();
  expect(rescan).not.toHaveBeenCalled();
  rescan.mockReturnValueOnce({
    ...folder,
    clips: [
      { ...clip(0, "a.mp4"), width: 640, height: 360 },
      { ...clip(1, "c.mp4"), relativePath: "sub/c.mp4" },
    ],
  });
  find(".gui-confirm[open] .gui-primary").click();
  await vi.waitFor(() => expect(refresh.disabled).toBe(false));
  expect(find("#clips").textContent).toContain("640 × 360");
  expect(find("#clips").textContent).toContain("sub/c.mp4");
  expect(find("#clips").textContent).not.toContain("b.mp4");
  expect(find("#clips img").getAttribute("src")).toBe("/thumb-1.jpg");
  expect(find("#player").getAttribute("src")).toBe("/films/a.mp4?folder=2");
  expect(document.querySelector("#clips input:checked, .order-card")).toBeNull();
  expect(find<HTMLInputElement>("#settings-completion-sound").checked).toBe(true);
  expect(window.localStorage.getItem("video-trim-merger.completionSound")).toBe("true");
  find("#clips input").click();
  expect(find("#range-picker").hidden).toBe(true);
  expect(find("#apply-state").textContent).toBe("除外区間なし");
});

it("confirms selection alone and clears it on success", async () => {
  const { refresh, rescan } = await loadVideos();
  find("#clips input").click();
  refresh.click();
  expect(rescan).not.toHaveBeenCalled();
  find(".gui-confirm .gui-primary").click();
  await vi.waitFor(() => expect(refresh.disabled).toBe(false));
  expect(rescan).toHaveBeenCalledOnce();
  expect(document.querySelector("#clips input:checked, .order-card")).toBeNull();
});

it("resumes queued thumbnails with the committed path after an in-flight thumbnail fails", async () => {
  let rejectFirst!: (reason: string) => void;
  const first = new Promise<string>((_, reject) => {
    rejectFirst = reject;
  });
  const getImage = vi.fn().mockReturnValueOnce(first).mockResolvedValue("/retried.jpg");
  invoke.mockImplementation(async (command) => {
    if (command === "open_folder") return folder;
    if (command === "thumbnail") return getImage();
    if (command === "preview_path") return "/films/a.mp4";
    return null;
  });
  await import("../src/main");
  await openFolder();
  expect(getImage).toHaveBeenCalledOnce();
  find('button[aria-label="設定"]').click();
  const path = find<HTMLInputElement>("#ffmpeg-path");
  path.value = "/incomplete";
  path.dispatchEvent(new Event("input"));
  rejectFirst("missing tool");
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(getImage).toHaveBeenCalledOnce();
  path.value = "/bin/ffmpeg";
  path.dispatchEvent(new Event("input"));
  find(".gui-close").click();
  await vi.waitFor(() => {
    for (const img of document.querySelectorAll("#clips img")) {
      expect(img.getAttribute("src")).toBe("/retried.jpg");
    }
  });
  expect(invoke).toHaveBeenCalledWith(
    "thumbnail",
    expect.objectContaining({
      tools: { ffmpeg: "/bin/ffmpeg", ffprobe: "" },
    }),
  );
});
