// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { mockDialogs } from "./dialogs";
import type { Exclusion } from "../src/lib/edits";

const invoke = vi.hoisted(() =>
  vi.fn<(command: string, args?: Record<string, unknown>) => Promise<unknown>>(),
);
vi.mock("@tauri-apps/api/core", () => ({
  invoke,
  convertFileSrc: () => "asset://preview",
  Channel: class {
    constructor(public onmessage: (value: unknown) => void) {}
  },
}));

const page = readFileSync("index.html", "utf8");
const root = "/fixtures";
const gpuAvailable = { available: true, message: "h264_videotoolbox" };
const result = {
  path: `${root}/merged.mp4`,
  videoProcessing: "映像は無劣化コピーしました。",
  record: "{}",
  sources: ["first.mp4", "subfolder/second.mp4"],
  postExportActions: true,
};
function video(id: number, relativePath: string) {
  return {
    id,
    name: relativePath.split("/").at(-1),
    relativePath,
    duration: 2,
    width: 160,
    height: 90,
    captureDay: null,
    capturedAt: null,
  };
}
const original = [...result.sources, "unselected.mp4"].map((path, id) => video(id, path));
const output = video(3, "merged.mp4");
const retry = {
  kind: "full",
  reason: "再エンコードが必要です。",
  changes: [] as string[],
  excludedRanges: 0,
  silencedRanges: 0,
  unverifiedAudioSources: [] as number[],
};
const responses = new Map<string, (args?: Record<string, unknown>) => unknown>();
type ClipEdits = { id: number; exclusions: Exclusion[] };
const untrimmedClips: [ClipEdits, ClipEdits] = [
  { id: 0, exclusions: [] },
  { id: 1, exclusions: [] },
];

function find<T extends HTMLElement>(selector: string): T {
  const node = document.querySelector<T>(selector);
  if (!node) throw new Error(`Missing ${selector}`);
  return node;
}

function click(selector: string): void {
  find<HTMLButtonElement>(selector).click();
}

function toggleSettings(...selectors: string[]): void {
  click(".app-header [aria-label=設定]");
  expect(dialog("settings").open).toBe(true);
  for (const selector of selectors) click(selector);
  click(".gui-close");
}

function toggleGpu(): void {
  toggleSettings("#settings-use-gpu");
}

const soundSwitch = "#settings-completion-sound";
const skipSwitch = "#settings-skip-reencode-confirmation";
const confirmationSounds = () =>
  invoke.mock.calls.filter(([name]) => name === "play_confirmation_sound");

function dialog(id: "settings" | "result" | "confirm"): HTMLDialogElement {
  return find<HTMLDialogElement>(
    id === "result" ? "#result-dialog" : id === "settings" ? ".gui-settings" : ".gui-confirm[open]",
  );
}

function stopButton(): HTMLButtonElement | null {
  return document.querySelector(".gui-confirm[open] .gui-danger");
}

function expectPreparation(clips: ClipEdits[] = untrimmedClips, gpuMode = "enabled"): void {
  expect(invoke).toHaveBeenCalledWith("prepare_export", {
    clips,
    gpuMode,
    tools: { ffmpeg: "", ffprobe: "" },
    playSound: false,
    operationId: expect.any(String),
    progress: expect.anything(),
  });
}

async function beginSave(): Promise<void> {
  click("#apply-edits");
  await vi.waitFor(() => expect(find("#apply-state").textContent).toContain("除外適用済み"));
  click("#export");
}

function trimOneClip(): void {
  click(".clip-row:nth-child(2) input");
  click("#add-range");
  const end = find<HTMLInputElement>("#range-end");
  end.valueAsNumber = 1;
  end.dispatchEvent(new Event("change"));
  responses.set("apply_edits", () => 1);
}

async function saveSuccessfully(): Promise<void> {
  await beginSave();
  await vi.waitFor(() => expect(dialog("result").open).toBe(true));
}

async function expectKept(): Promise<void> {
  await vi.waitFor(() => expect(find<HTMLButtonElement>("#choose-folder").disabled).toBe(false));
  expect(invoke).toHaveBeenCalledWith("dismiss_export_result");
  expect(invoke.mock.calls.filter(([cmd]) => cmd === "refresh_after_export")).toHaveLength(1);
  expect(dialog("result").open).toBe(false);
  expect(invoke).not.toHaveBeenCalledWith("trash_export_sources");
}

function mountPage(): void {
  document.body.innerHTML = new DOMParser().parseFromString(page, "text/html").body.innerHTML;
  mockDialogs();
}

async function chooseTwoVideos(): Promise<void> {
  click("#choose-folder");
  await vi.waitFor(() => expect(find<HTMLButtonElement>("#choose-folder").disabled).toBe(false));
  click(".clip-row:first-child input");
  click(".clip-row:nth-child(2) input");
}

async function scanVideos(): Promise<void> {
  const button = find<HTMLButtonElement>("#scan-caps");
  expect(button.disabled).toBe(false);
  button.click();
  await vi.waitFor(() => expect(button.disabled).toBe(false));
}

beforeEach(async () => {
  vi.resetModules();
  invoke.mockReset();
  window.localStorage.clear();
  mountPage();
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
  responses.clear();
  responses.set("check_update", () => null);
  responses.set("gpu_status", () => gpuAvailable);
  responses.set("open_folder", () => ({ root, name: "fixtures", clips: original, warnings: [] }));
  responses.set("refresh_after_export", () => ({ clips: [output, ...original], warnings: [] }));
  responses.set("preview_path", () => `${root}/first.mp4`);
  responses.set("apply_edits", () => 4);
  responses.set("prepare_export", () => ({ reencode: null }));
  responses.set("export_video", () => result);
  responses.set("play_confirmation_sound", () => undefined);
  responses.set("open_exported_video", () => undefined);
  responses.set("dismiss_export_result", () => undefined);
  invoke.mockImplementation(async (command, args) => {
    const response = responses.get(command);
    if (!response) throw new Error(`Unexpected command ${command}`);
    return response(args);
  });
  await import("../src/main");
  await chooseTwoVideos();
});

afterEach(() => {
  window.dispatchEvent(new Event("pagehide"));
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe("saving with exclusion edits", () => {
  function expectApplyGuidance(): void {
    const save = find<HTMLButtonElement>("#export");
    expect(save.disabled).toBe(false);
    save.click();
    expect(find("#status").textContent).toBe(
      "除外区間に未適用の変更があります。『除外区間を適用』を押してから保存してください",
    );
    const commands = invoke.mock.calls.map(([command]) => command);
    expect(commands).not.toContain("prepare_export");
    expect(commands).not.toContain("export_video");
  }

  function expectSingleSaveBlocked(): void {
    expect(find<HTMLButtonElement>("#export").disabled).toBe(true);
    const hint = find("#export-hint");
    expect(hint.hidden).toBe(false);
    expect(hint.textContent?.trim()).toBe("動画を1本だけ保存するには、除外区間を設定してください");
  }

  it("allows scanning one clip and only saves when a detected range is applied", async () => {
    click(".clip-row:nth-child(2) input");
    expectSingleSaveBlocked();

    let ranges: { start: number; end: number }[] = [];
    responses.set("scan_caps", () => ({ clips: [{ id: 0, ranges }] }));
    await scanVideos();
    expect(find("#progress-label").textContent).toBe("0件のキャップ候補を検出しました。");
    expectSingleSaveBlocked();

    ranges = [{ start: 0, end: 1 }];
    await scanVideos();
    expect(find("#export-hint").hidden).toBe(true);
    expectApplyGuidance();

    responses.set("apply_edits", () => 1);
    responses.set("prepare_export", () => null);
    await beginSave();
    await vi.waitFor(() => expect(find("#status").textContent).toBe("書き出しを取り消しました。"));
    expectPreparation([{ id: 0, exclusions: [{ start: 0, end: 1, kind: "cap" }] }]);

    ranges = [];
    await scanVideos();
    expectSingleSaveBlocked();
  });

  it("requires a remaining segment and blocks a single clip after deleting its last manual range", async () => {
    click(".clip-row:nth-child(2) input");
    click("#add-range");
    expectApplyGuidance();
    responses.set("apply_edits", () => {
      throw new Error("採用する区間がありません。除外範囲を見直してください。");
    });
    click("#apply-edits");
    await vi.waitFor(() =>
      expect(find("#status").textContent).toContain("採用する区間がありません"),
    );
    expectApplyGuidance();

    const end = find<HTMLInputElement>("#range-end");
    end.valueAsNumber = 1;
    end.dispatchEvent(new Event("change"));
    responses.set("apply_edits", () => 1);
    responses.set("prepare_export", () => null);
    await beginSave();
    await vi.waitFor(() => expect(find("#status").textContent).toBe("書き出しを取り消しました。"));
    expectPreparation([{ id: 0, exclusions: [{ start: 0, end: 1, kind: "manual" }] }]);

    click("#remove-range");
    expectSingleSaveBlocked();
    find("#export").dispatchEvent(new Event("click"));
    expect(invoke.mock.calls.filter(([command]) => command === "prepare_export")).toHaveLength(1);
  });

  it("saves selected clips in order without scanning or applying exclusions", async () => {
    expect(find<HTMLButtonElement>("#export").disabled).toBe(false);
    expect(find("#export-hint").textContent).toBe("選んだ動画はスキャンせずに結合・保存できます。");
    find('#order [data-clip="1"]').dispatchEvent(
      new KeyboardEvent("keydown", { key: "ArrowLeft", altKey: true, bubbles: true }),
    );
    click("#export");

    await vi.waitFor(() => expect(dialog("result").open).toBe(true));
    expect(
      invoke.mock.calls.filter(
        ([command]) =>
          !["check_update", "gpu_status", "open_folder", "preview_path"].includes(command),
      ),
    ).toEqual([
      [
        "prepare_export",
        {
          clips: [...untrimmedClips].reverse(),
          gpuMode: "enabled",
          tools: { ffmpeg: "", ffprobe: "" },
          playSound: false,
          operationId: expect.any(String),
          progress: expect.anything(),
        },
      ],
      [
        "export_video",
        {
          partial: false,
          reencode: false,
          playSound: false,
          operationId: expect.any(String),
          progress: expect.anything(),
        },
      ],
    ]);
    expect(find("#result-path").textContent).toBe(result.path);
    expect(find("#result-video-processing").textContent).toBe(result.videoProcessing);
    click("#keep-sources");
    await expectKept();
  });

  it("preserves an added or changed range until it is explicitly applied", async () => {
    click("#add-range");
    expectApplyGuidance();
    expect(invoke).not.toHaveBeenCalledWith("apply_edits", expect.anything());

    const end = find<HTMLInputElement>("#range-end");
    end.valueAsNumber = 1;
    end.dispatchEvent(new Event("change"));
    expectApplyGuidance();
    expect(end.valueAsNumber).toBe(1);
    await saveSuccessfully();

    const clips: ClipEdits[] = [
      { id: 0, exclusions: [{ start: 0, end: 1, kind: "manual" }] },
      untrimmedClips[1],
    ];
    expect(invoke).toHaveBeenCalledWith("apply_edits", { clips });
    expectPreparation(clips);
    click("#keep-sources");
    await expectKept();
  });

  it("requires another successful apply after deleting the last applied range", async () => {
    click("#add-range");
    click("#apply-edits");
    await vi.waitFor(() => expect(find("#apply-state").textContent).toContain("除外適用済み"));

    click("#remove-range");
    expectApplyGuidance();
    expect(find("#range-controls").hidden).toBe(true);

    click(".clip-row:nth-child(2) input");
    expectSingleSaveBlocked();
    expect(find("#status").hidden).toBe(true);
    click(".clip-row:nth-child(2) input");
    expect(find("#export-hint").hidden).toBe(true);
    expectApplyGuidance();

    responses.set("apply_edits", () => {
      throw new Error("動画の確認に失敗しました。");
    });
    click("#apply-edits");
    await vi.waitFor(() => expect(find("#status").textContent).toContain("動画の確認に失敗"));
    expectApplyGuidance();

    responses.set("apply_edits", () => 4);
    await saveSuccessfully();
    expectPreparation();
    click("#keep-sources");
    await expectKept();
  });

  it("keeps an edit pending after deselecting the clip and applying other selected clips", async () => {
    const first = '.clip-row input[aria-label="first.mp4 を結合対象にする"]';
    click("#add-range");
    click(first);
    click("#apply-edits");
    await vi.waitFor(() => expect(find("#apply-state").textContent).toContain("除外適用済み"));
    click(first);

    expectApplyGuidance();
  });

  it("requires applying candidates found by a scan or removed by a later scan", async () => {
    const cap = { start: 0, end: 1 };
    let ranges = [cap];
    responses.set("scan_caps", () => ({ clips: [{ id: 0, ranges }] }));
    await scanVideos();
    expectApplyGuidance();
    click("#apply-edits");
    await vi.waitFor(() => expect(find("#apply-state").textContent).toContain("除外適用済み"));
    await scanVideos();
    expect(find("#apply-state").textContent).toContain("除外適用済み");

    ranges = [];
    await scanVideos();
    expectApplyGuidance();
  });

  it("seeks to a short unscanned tail and only undoes that range, keeping overlapping edits", async () => {
    click("#add-range");
    const reason = find<HTMLInputElement>("#range-reason");
    reason.value = "手ブレ";
    reason.dispatchEvent(new Event("input"));
    const cap = { start: 0, end: 1 };
    const tail = { start: 1.966633, end: 2 };
    responses.set("scan_caps", () => ({
      clips: [
        { id: 0, ranges: [cap], unscanned: [tail] },
        { id: 1, ranges: [], unscanned: [] },
      ],
    }));
    await scanVideos();
    expect(find("#task-progress").hidden).toBe(true);
    expect(find("#status").textContent).toContain("検査済みの範囲でキャップ候補を1件");
    expect(find("#status").textContent).toContain("first.mp4　未検査 1区間");
    for (const [kind, label] of [
      ["cap", "レンズキャップ"],
      ["unscanned", "未検査"],
      ["manual", "手作業"],
    ] as const) {
      expect(find(`#range-picker option.${kind}`).textContent).toContain(label);
      expect(find(`.exclusion.${kind} button`).getAttribute("aria-label")).toContain(label);
    }
    const picker = find<HTMLSelectElement>("#range-picker");
    picker.value = find<HTMLOptionElement>("option.unscanned").value;
    picker.dispatchEvent(new Event("change"));
    expect(picker.className).toBe("unscanned");
    expect(find("#range-kind").textContent).toBe("未検査");
    expect(find<HTMLInputElement>("#range-start").valueAsNumber).toBe(tail.start);
    expect(find("#editor-note").textContent).toContain("書き出せない場合");
    const player = find<HTMLVideoElement>("#player");
    player.dispatchEvent(new Event("loadedmetadata"));
    expect(player.currentTime).toBe(tail.start);
    expectApplyGuidance();
    click("#apply-edits");
    await vi.waitFor(() => expect(find("#apply-state").textContent).toContain("除外適用済み"));
    const detected = { ...cap, kind: "cap" };
    const manual = { start: 0, end: 2, kind: "manual", reason: "手ブレ" };
    expect(invoke).toHaveBeenCalledWith("apply_edits", {
      clips: [
        { id: 0, exclusions: [detected, { ...tail, kind: "unscanned" }, manual] },
        untrimmedClips[1],
      ],
    });
    await scanVideos();
    expect(find("#apply-state").textContent).toContain("除外適用済み");
    player.currentTime = 0;
    click(".exclusion.unscanned button");
    expect(player.currentTime).toBe(tail.start);
    click("#remove-range");
    expect(document.querySelector("option.unscanned")).toBeNull();
    expectApplyGuidance();
    click("#apply-edits");
    await vi.waitFor(() => expect(find("#apply-state").textContent).toContain("除外適用済み"));
    expect(invoke).toHaveBeenLastCalledWith("apply_edits", {
      clips: [{ id: 0, exclusions: [detected, manual] }, untrimmedClips[1]],
    });
  });

  it("distinguishes a completely unscanned result and keeps exclusions after preview errors", async () => {
    const full = { start: 0, end: 2 };
    responses.set("scan_caps", () => ({
      clips: [0, 1].map((id) => ({ id, ranges: [], unscanned: [full] })),
    }));
    await scanVideos();
    expect(find("#status").textContent).toContain("まったく検査できませんでした");
    expect(find("#status").textContent).not.toContain("0件");
    click(".exclusion.unscanned button");
    const player = find("#player");
    player.dispatchEvent(new Event("error"));
    player.dispatchEvent(new Event("error"));
    expect(find("#preview-empty").textContent).toContain("プレビューできません");
    expect(find("#range-kind").textContent).toBe("未検査");
    click(".clip-row:nth-child(2) button");
    expect(find("option.unscanned").textContent).toContain("00:00:00.00 – 00:00:02.00");
  });

  it("does not exclude a failed command or report normal zero results on an incomplete scan", async () => {
    const failure = { id: 1, ranges: [], error: "FFmpeg を起動できません。" };
    responses.set("scan_caps", () => ({
      clips: [{ id: 0, ranges: [], unscanned: [{ start: 1, end: 2 }] }, failure],
    }));
    await scanVideos();
    expect(find("#status").textContent).toContain("検査済みの範囲にキャップ候補はありません");
    expect(find("#status").textContent).not.toContain("0件");
    expect(find("#status").textContent).toContain(failure.error);
    expect(find("option.unscanned").textContent).toContain("未検査");
    click(".clip-row:nth-child(2) button");
    expect(find("#range-picker").hidden).toBe(true);
    responses.set("scan_caps", () => ({ clips: [{ ...failure, id: 0 }, failure] }));
    await scanVideos();
    expect(find("#status").textContent).not.toContain("0件");
    expect(find("#status").textContent).not.toContain("追加しました");
    click(".clip-row:first-child button");
    expect(find("option.unscanned").textContent).toContain("未検査");
    responses.set("scan_caps", () => ({
      clips: [0, 1].map((id) => ({ id, ranges: [], unscanned: [] })),
    }));
    await scanVideos();
    expect(find("#range-picker").hidden).toBe(true);
    expect(find("#progress-label").textContent).toBe("0件のキャップ候補を検出しました。");
  });
});

it("updates the scan button as videos are deselected", () => {
  const scan = find<HTMLButtonElement>("#scan-caps");
  const first = find<HTMLInputElement>(".clip-row:first-child input");
  const second = find<HTMLInputElement>(".clip-row:nth-child(2) input");

  expect(scan.disabled).toBe(false);
  expect(scan.textContent).toBe("選択した2本から不要な区間を探す");
  first.click();
  expect(scan.disabled).toBe(false);
  expect(scan.textContent).toBe("選択した1本から不要な区間を探す");
  second.click();
  expect(scan.disabled).toBe(true);
  expect(scan.textContent).toBe("選択した動画から不要な区間を探す");
  expect(find<HTMLButtonElement>("#export").disabled).toBe(true);
  expect(find("#export-hint").hidden).toBe(true);
  expect(find("#export").hasAttribute("aria-describedby")).toBe(false);
});

async function restart(): Promise<void> {
  window.dispatchEvent(new Event("pagehide"));
  vi.resetModules();
  mountPage();
  await import("../src/main");
}

describe("completion sound", () => {
  const option = () => find<HTMLInputElement>(soundSwitch);

  it("starts silent and passes the saved choice to scans and both export commands", async () => {
    responses.set("scan_caps", () => ({ clips: [{ id: 0, ranges: [] }] }));
    expect(option().checked).toBe(false);
    expect(option().labels?.[0]?.textContent.trim()).toBe("処理終了・確認待ちに効果音を鳴らす");
    await scanVideos();
    expect(invoke).toHaveBeenCalledWith("scan_caps", expect.objectContaining({ playSound: false }));

    toggleSettings(soundSwitch);
    await restart();
    expect(option().checked).toBe(true);
    await chooseTwoVideos();
    const player = find<HTMLVideoElement>("#player");
    player.volume = 0.25;
    player.muted = true;
    await scanVideos();
    await saveSuccessfully();
    for (const command of ["scan_caps", "prepare_export", "export_video"]) {
      expect(invoke).toHaveBeenCalledWith(command, expect.objectContaining({ playSound: true }));
    }
    expect(confirmationSounds()).toHaveLength(0);
    expect(player.volume).toBe(0.25);
    expect(player.muted).toBe(true);
    click("#keep-sources");
    await expectKept();
    toggleSettings(soundSwitch);
    await restart();
    expect(option().checked).toBe(false);
  });

  it("keeps the choice for this session when storage fails", async () => {
    vi.spyOn(Storage.prototype, "setItem").mockImplementationOnce(() => {
      throw new Error("Storage unavailable");
    });
    click(".app-header [aria-label=設定]");
    option().click();
    expect(find(".gui-notice[open]").textContent).toContain("効果音の設定を保存できませんでした");
    click(".gui-notice[open] button");
    click(".gui-close");
    await saveSuccessfully();
    expect(invoke).toHaveBeenCalledWith(
      "export_video",
      expect.objectContaining({ playSound: true }),
    );
    click("#keep-sources");
    await expectKept();
    await restart();
    expect(option().checked).toBe(false);
  });
});

describe("GPU assistance", () => {
  function expectOption(checked: boolean, disabled: boolean): void {
    const checkbox = find<HTMLInputElement>("#settings-use-gpu");
    expect(checkbox.checked).toBe(checked);
    expect(checkbox.disabled).toBe(disabled);
  }

  const preference = "video-trim-merger.useGpu";
  const unavailable = { available: false, message: "対応するエンコーダーがありません。" };

  it("uses the probe as the default without persisting an automatic choice", async () => {
    expect(find(".app-footer").textContent).not.toContain("GPU支援");
    expectOption(true, false);
    click(".app-header [aria-label=設定]");
    const section = find(".gui-settings-body .gui-section:last-child");
    expect(section.querySelector("label")?.textContent.trim()).toBe("GPU支援を使う");
    expect(section.querySelectorAll("input, button")).toHaveLength(3);
    expect(section.querySelector("[role=switch]")).toBe(find("#settings-use-gpu"));
    expect(section.querySelector("p, [role=status]")).toBeNull();
    click(".gui-close");
    responses.set("gpu_status", () => unavailable);
    await restart();
    expectOption(false, true);
    expect(window.localStorage.getItem(preference)).toBeNull();
    responses.set("gpu_status", () => gpuAvailable);
    await restart();
    expectOption(true, false);
  });

  function changePath(tool: string, path: string): void {
    const input = find<HTMLInputElement>(`#${tool}-path`);
    input.value = path;
    input.dispatchEvent(new Event("input"));
  }

  it("restores the selected pair for media operations, then restores automatic detection on clearing", async () => {
    toggleGpu();
    const tools = { ffmpeg: "/Video Tools/ffmpeg", ffprobe: "/Video Tools/ffprobe" };
    click(".app-header [aria-label=設定]");
    changePath("ffmpeg", tools.ffmpeg);
    changePath("ffprobe", tools.ffprobe);
    expectOption(false, true);
    await restart();
    expect(find<HTMLInputElement>("#ffmpeg-path").value).toBe(tools.ffmpeg);
    expect(find<HTMLInputElement>("#ffprobe-path").value).toBe(tools.ffprobe);
    await chooseTwoVideos();
    expectOption(false, false);
    responses.set("scan_caps", () => ({ clips: [{ id: 0, ranges: [] }] }));
    await scanVideos();
    await saveSuccessfully();
    click("#keep-sources");
    await expectKept();
    for (const command of [
      "gpu_status",
      "open_folder",
      "preview_path",
      "scan_caps",
      "prepare_export",
      "refresh_after_export",
    ]) {
      expect(invoke).toHaveBeenCalledWith(command, expect.objectContaining({ tools }));
    }
    expect(invoke).toHaveBeenCalledWith(
      "prepare_export",
      expect.objectContaining({ gpuMode: "off" }),
    );
    click(".app-header [aria-label=設定]");
    changePath("ffmpeg", "");
    changePath("ffprobe", "");
    await restart();
    expect(invoke).toHaveBeenLastCalledWith("gpu_status", { tools: { ffmpeg: "", ffprobe: "" } });
    expectOption(false, false);
  });

  it("reports unavailable storage without interrupting every keystroke and uses the in-memory path", async () => {
    const save = vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("Storage unavailable");
    });
    click(".app-header [aria-label=設定]");
    changePath("ffmpeg", "/bin/ff");
    expect(find(".gui-notice[open]").textContent).toContain("保存できません");
    click(".gui-notice[open] button");
    changePath("ffmpeg", "/bin/ffmpeg");
    expect(document.querySelector(".gui-notice[open]")).toBeNull();
    save.mockRestore();
    click(".gui-close");
    await saveSuccessfully();
    expect(invoke).toHaveBeenCalledWith(
      "prepare_export",
      expect.objectContaining({
        tools: { ffmpeg: "/bin/ffmpeg", ffprobe: "" },
      }),
    );
  });

  it("notifies before using automatic detection if the saved paths cannot be restored", async () => {
    window.localStorage.setItem("video-trim-merger.toolPaths", "broken");
    await restart();
    expect(find(".gui-notice[open]").textContent).toContain("自動検出");
    click(".gui-notice[open] button");
    expect(find<HTMLInputElement>("#ffmpeg-path").value).toBe("");
  });

  it("discards stale automatic probes and respects a newer manual GPU test", async () => {
    let finish!: (status: typeof gpuAvailable) => void;
    responses.set(
      "gpu_status",
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    );
    await restart();
    click(".app-header [aria-label=設定]");
    vi.useFakeTimers();
    try {
      changePath("ffmpeg", "/bin/a");
      await vi.advanceTimersByTimeAsync(1000);
      changePath("ffmpeg", "/bin/b");
      find("#ffmpeg-path").dispatchEvent(new Event("change"));
      finish(gpuAvailable);
      await vi.advanceTimersByTimeAsync(499);
      expectOption(false, true);
      expect(invoke).not.toHaveBeenCalledWith("gpu_status", {
        tools: { ffmpeg: "/bin/a", ffprobe: "" },
      });
      await vi.advanceTimersByTimeAsync(1);
      expect(invoke).toHaveBeenLastCalledWith("gpu_status", {
        tools: { ffmpeg: "/bin/b", ffprobe: "" },
      });
      responses.set("check_tool", () => ({
        message: "FFmpeg 9.1",
        warning: "GPU 未対応",
        gpu: unavailable,
      }));
      click("#check-ffmpeg-path");
      await vi.advanceTimersByTimeAsync(0);
      finish(gpuAvailable);
      await vi.advanceTimersByTimeAsync(0);
      expectOption(false, true);
      responses.set("gpu_status", () => gpuAvailable);
      changePath("ffprobe", "/bin/c");
      find("#ffprobe-path").dispatchEvent(new KeyboardEvent("keydown", { key: "Enter" }));
      await vi.advanceTimersByTimeAsync(500);
      expectOption(true, false);
      expect(window.localStorage.getItem(preference)).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("preserves a legacy opt-out when the startup probe succeeds", async () => {
    window.localStorage.setItem(preference, "false");
    await restart();
    expectOption(false, false);
    expect(window.localStorage.getItem(preference)).toBe("false");
  });

  it("keeps a temporary GPU choice and dismisses the save error with OK", () => {
    vi.spyOn(Storage.prototype, "setItem").mockImplementationOnce(() => {
      throw new Error("Storage unavailable");
    });
    click(".app-header [aria-label=設定]");
    click("#settings-use-gpu");
    const dismiss = find<HTMLButtonElement>(".gui-notice[open] button");
    expect(dismiss.textContent).toBe("OK");
    dismiss.click();
    expect(dialog("settings").open).toBe(true);
    expectOption(false, false);
    expect(window.localStorage.getItem(preference)).toBeNull();
  });

  it("persists both choices across restarts and a temporarily unavailable driver", async () => {
    toggleGpu();
    expectOption(false, false);
    await saveSuccessfully();
    expectPreparation(untrimmedClips, "off");
    click("#keep-sources");
    await expectKept();
    await restart();
    expectOption(false, false);
    toggleGpu();
    expect(window.localStorage.getItem(preference)).toBe("true");
    responses.set("gpu_status", () => unavailable);
    await restart();
    expectOption(true, true);
    expect(window.localStorage.getItem(preference)).toBe("true");
    responses.set("gpu_status", () => gpuAvailable);
    await restart();
    expectOption(true, false);
  });

  it("falls back on a failed probe and restores the saved choice on restart", async () => {
    window.localStorage.setItem(preference, "true");
    responses.set("gpu_status", () => Promise.reject("FFmpeg が見つかりません。"));
    await restart();
    await chooseTwoVideos();
    await saveSuccessfully();
    expectPreparation(untrimmedClips, "unavailable");
    click("#keep-sources");
    await expectKept();
    expectOption(true, true);
    expect(window.localStorage.getItem(preference)).toBe("true");
    responses.set("gpu_status", () => gpuAvailable);
    await restart();
    expectOption(true, false);
  });

  it.each(["automatic", "manual"])(
    "does not use GPU or block stream copy during a pending %s check",
    async (choice) => {
      let finish!: (value: typeof gpuAvailable) => void;
      responses.set(
        "gpu_status",
        () =>
          new Promise((resolve) => {
            finish = resolve;
          }),
      );
      if (choice === "manual") {
        toggleGpu();
        toggleGpu();
      }
      await restart();
      await chooseTwoVideos();
      expectOption(choice === "manual", true);
      click("#export");
      await vi.waitFor(() => expect(dialog("result").open).toBe(true));
      expectPreparation(untrimmedClips, "checking");
      finish(gpuAvailable);
      click("#keep-sources");
      await expectKept();
      expectOption(true, false);
    },
  );

  it.each(["prepare_export", "export_video"])(
    "limits an unsupported target on %s to this export",
    async (command) => {
      const gpuUnavailable = "GPUを初期化できませんでした。";
      responses.set(command, () =>
        command === "prepare_export"
          ? { reencode: retry, gpuUnavailable }
          : { retry, gpuUnavailable },
      );
      click("#export");
      await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
      click(".gui-confirm[open] [autofocus]");
      await vi.waitFor(() => expect(find<HTMLButtonElement>("#export").disabled).toBe(false));
      expectOption(true, false);
      expect(window.localStorage.getItem(preference)).toBeNull();
      invoke.mockClear();
      click("#export");
      expectPreparation();
      await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
      click(".gui-confirm[open] [autofocus]");
    },
  );

  it("keeps approval and reports the actual encoder and reason after a fallback", async () => {
    const videoProcessing = "GPUの初期化に失敗したため、CPU（libx264）で処理しました。";
    responses.set("prepare_export", () => ({ reencode: retry }));
    responses.set("export_video", () => ({
      ...result,
      videoProcessing,
      gpuUnavailable: "GPUの初期化に失敗しました。",
    }));
    toggleGpu();
    toggleGpu();
    click("#export");
    expectPreparation();
    expect(find<HTMLButtonElement>(".app-header [aria-label=設定]").disabled).toBe(true);
    await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
    expect(invoke).not.toHaveBeenCalledWith("export_video", expect.anything());
    click(".gui-confirm[open] .gui-primary");
    await vi.waitFor(() => expect(dialog("result").open).toBe(true));
    expect(find("#result-video-processing").textContent).toBe(videoProcessing);
    click("#keep-sources");
    await expectKept();
    expectOption(true, false);
    expect(window.localStorage.getItem(preference)).toBe("true");
  });
});

describe("save destination", () => {
  it("shows a save preparation error and allows retrying without a scan", async () => {
    const reason = "保存先の選択に失敗しました。保存ダイアログを表示できません。";
    responses.set("prepare_export", () => Promise.reject(reason));

    click("#export");

    await vi.waitFor(() => expect(find("#status").textContent).toBe(reason));
    expect(find<HTMLButtonElement>("#export").disabled).toBe(false);
    expect(invoke.mock.calls.map(([command]) => command)).not.toContain("export_video");

    responses.set("prepare_export", () => ({ reencode: null }));
    click("#export");
    await vi.waitFor(() => expect(dialog("result").open).toBe(true));
    click("#keep-sources");
    await expectKept();
  });

  it("does not export when the native save dialog is cancelled", async () => {
    responses.set("prepare_export", () => null);

    await beginSave();

    expectPreparation();
    await vi.waitFor(() => expect(find("#status").textContent).toBe("書き出しを取り消しました。"));
    expect(invoke).not.toHaveBeenCalledWith("export_video", expect.anything());
    expect(find<HTMLButtonElement>("#export").disabled).toBe(false);
  });

  it("exports the destination accepted by the native dialog without another confirmation", async () => {
    const show = vi.spyOn(HTMLDialogElement.prototype, "showModal");

    await saveSuccessfully();

    expect(show.mock.contexts).toEqual([dialog("result")]);
    expect(invoke).toHaveBeenCalledWith("export_video", {
      partial: false,
      reencode: false,
      playSound: false,
      operationId: expect.any(String),
      progress: expect.anything(),
    });
  });
});

describe("single-clip conversion", () => {
  it.each(["partial", "exclude", "full"])(
    "exports a prepared %s plan without prompting and displays the edit record",
    async (kind) => {
      trimOneClip();
      const show = vi.spyOn(HTMLDialogElement.prototype, "showModal");
      const record = { mode: kind, source: "first.mp4" };
      responses.set("prepare_export", () => ({ reencode: { ...retry, kind } }));
      responses.set("export_video", () => ({
        ...result,
        sources: ["first.mp4"],
        record: JSON.stringify(record),
      }));

      await saveSuccessfully();

      expectPreparation([{ id: 0, exclusions: [{ start: 0, end: 1, kind: "manual" }] }]);
      expect(invoke).toHaveBeenCalledWith(
        "export_video",
        expect.objectContaining({ partial: kind !== "full", reencode: kind === "full" }),
      );
      expect(show.mock.contexts).toEqual([dialog("result")]);
      expect(find("#record").textContent).toBe(JSON.stringify(record, null, 2));
      click("#keep-sources");
      await expectKept();
    },
  );

  it("stops if a retry would repeat the same partial export", async () => {
    trimOneClip();
    const partial = { ...retry, kind: "partial" };
    const exportCalls = () => invoke.mock.calls.filter(([command]) => command === "export_video");
    responses.set("prepare_export", () => ({ reencode: partial }));
    responses.set("export_video", () => (exportCalls().length === 1 ? { retry: partial } : result));

    await beginSave();

    await vi.waitFor(() =>
      expect(find("#status").textContent).toContain("書き出しを完了できませんでした。"),
    );
    expect(exportCalls()).toHaveLength(1);
    expect(document.querySelector("dialog[open]")).toBeNull();
  });
});

describe("export approval", () => {
  const exportCalls = () => invoke.mock.calls.filter(([name]) => name === "export_video");

  it("defaults to manual approval and remembers both choices independently of sound", async () => {
    const skip = () => find<HTMLInputElement>(skipSwitch);
    expect(skip().getAttribute("role")).toBe("switch");
    expect(skip().labels?.[0]?.textContent.trim()).toBe("再エンコードの確認をスキップする");
    expect(skip().checked).toBe(false);
    toggleSettings(skipSwitch);
    await restart();
    expect(skip().checked).toBe(true);
    expect(find<HTMLInputElement>(soundSwitch).checked).toBe(false);
    toggleSettings(skipSwitch, soundSwitch);
    await restart();
    expect(skip().checked).toBe(false);
    expect(find<HTMLInputElement>(soundSwitch).checked).toBe(true);
  });

  it("summarizes actual counts, keeping diagnostics and filenames inside details", async () => {
    const reason = "書き出しを中止します.mp4 の設定が異なります。";
    const change = "second.mp4 の 1.100000 ～ 1.200000 秒を無音で補います。";
    responses.set("prepare_export", () => ({
      reencode: { ...retry, reason, changes: [change], excludedRanges: 1, silencedRanges: 12 },
    }));
    click("#export");
    await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
    const prompt = dialog("confirm");
    expect(find(".gui-confirm .gui-message").textContent).toContain("素材の形式が異なるため");
    expect(Array.from(prompt.querySelectorAll(":scope > ul li"), (li) => li.textContent)).toEqual([
      "読み取れない区間を映像・音声ごと除外：1区間",
      "音声の欠損を無音で補完：12区間",
    ]);
    const details = find<HTMLDetailsElement>(".gui-confirm details");
    expect(details.open).toBe(false);
    expect(details.textContent).toContain(reason);
    expect(details.textContent).toContain(change);
    expect(find(".gui-confirm summary").textContent).toBe("詳細");
    click(".gui-confirm summary");
    expect(details.open).toBe(true);
    expect(find(".gui-confirm .gui-primary").textContent).toBe("承認して書き出す");
    click(".gui-confirm [autofocus]");
    await vi.waitFor(() => expect(find<HTMLButtonElement>("#export").disabled).toBe(false));
    expect(invoke).not.toHaveBeenCalledWith("export_video", expect.anything());
    expect(confirmationSounds()).toHaveLength(0);
  });

  it.each(["close", "escape", "single", "retry"])(
    "never starts a conversion with unverified retained audio (%s)",
    async (scenario) => {
      if (scenario !== "close") toggleSettings(skipSwitch, soundSwitch);
      const blocked = {
        ...retry,
        unverifiedAudioSources: [scenario === "single" ? 1 : 2],
        changes: ["source.mp4 の診断"],
        excludedRanges: 2,
      };
      if (scenario === "single") trimOneClip();
      if (scenario === "retry") {
        responses.set("export_video", () => ({ retry: blocked }));
      } else {
        responses.set("prepare_export", () => ({ reencode: blocked }));
      }
      await beginSave();
      await vi.waitFor(() =>
        expect(find(".gui-notice[open] .gui-heading").textContent).toBe("書き出せません"),
      );
      const notice = find<HTMLDialogElement>(".gui-notice[open]");
      expect(notice.textContent).toContain(scenario === "single" ? "素材1" : "素材2");
      expect(notice.textContent).toContain("音声を失うおそれ");
      expect(notice.querySelector(":scope > ul")).toBeNull();
      expect(Array.from(notice.querySelectorAll("button"), (button) => button.textContent)).toEqual(
        ["OK"],
      );
      const details = find<HTMLDetailsElement>(".gui-notice details");
      expect(details.open).toBe(false);
      expect(details.textContent).toContain("source.mp4 の診断");
      if (scenario === "escape") {
        document.activeElement?.dispatchEvent(
          new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
        );
      } else {
        click(".gui-notice button");
      }
      await vi.waitFor(() => expect(find<HTMLButtonElement>("#export").disabled).toBe(false));
      expect(notice.open).toBe(false);
      expect(find("#status").textContent).toContain("書き出せません");
      expect(exportCalls()).toHaveLength(scenario === "retry" ? 1 : 0);
      expect(confirmationSounds()).toHaveLength(0);
    },
  );

  it("does not claim a cut for a copy-only adjustment without automatic exclusions", async () => {
    toggleSettings(skipSwitch, soundSwitch);
    responses.set("prepare_export", () => ({
      reencode: { ...retry, kind: "exclude", changes: ["キーフレームに再生設定を付加します。"] },
    }));
    click("#export");
    await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
    expect(find(".gui-confirm .gui-heading").textContent).toBe("連結の確認");
    expect(find(".gui-confirm .gui-message").textContent).toBe("再エンコードせずに連結します。");
    expect(dialog("confirm").querySelector(":scope > ul")).toBeNull();
    expect(confirmationSounds()).toHaveLength(0);
    click(".gui-confirm [autofocus]");
  });

  it("still confirms automatic cuts and skips only the subsequent first re-encode", async () => {
    toggleSettings(skipSwitch, soundSwitch);
    const show = vi.spyOn(HTMLDialogElement.prototype, "showModal");
    const change = "映像を復号できないため、音声とともに自動除外します。";
    responses.set("prepare_export", () => ({
      reencode: {
        ...retry,
        kind: "exclude",
        reason: "映像に破損があります。",
        changes: [change],
        excludedRanges: 1,
      },
    }));
    responses.set("export_video", () => (exportCalls().length === 1 ? { retry } : result));
    await beginSave();
    await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
    expect(find(".gui-confirm[open] .gui-heading").textContent).toBe("自動除外の確認");
    expect(find(".gui-confirm[open] > ul").textContent).toBe(
      "読み取れない区間を映像・音声ごと除外：1区間",
    );
    expect(find(".gui-confirm[open] details li").textContent).toBe(change);
    expect(invoke).not.toHaveBeenCalledWith("export_video", expect.anything());
    const prompt = dialog("confirm");
    click(".gui-confirm[open] .gui-primary");
    await vi.waitFor(() => expect(dialog("result").open).toBe(true));
    expect(show.mock.contexts).toEqual([prompt, dialog("result")]);
    expect(exportCalls()).toEqual([
      ["export_video", expect.objectContaining({ partial: true, reencode: false })],
      ["export_video", expect.objectContaining({ partial: false, reencode: true })],
    ]);
    expect(confirmationSounds()).toHaveLength(0);
    click("#keep-sources");
    await expectKept();
  });

  it.each([
    { skip: false, playSound: true },
    { skip: true, playSound: true },
    { skip: false, playSound: false },
    { skip: true, playSound: false },
  ])(
    "ends the export on a second re-encode request and resets on the next save (skip=$skip, sound=$playSound)",
    async ({ skip, playSound }) => {
      if (skip) toggleSettings(skipSwitch);
      if (playSound) toggleSettings(soundSwitch);
      const show = vi.spyOn(HTMLDialogElement.prototype, "showModal");
      const partial = {
        ...retry,
        kind: "partial",
        silencedRanges: 2,
        reason: "映像の形式を揃える必要があります。",
        changes: ["second.mp4 の映像を再エンコードします。"],
      };
      const verificationFailure = "部分再エンコード後のつなぎ目を検証できませんでした。";
      responses.set("prepare_export", () => ({ reencode: partial }));
      responses.set("export_video", () =>
        exportCalls().length === 1 ? { verificationFailure } : result,
      );

      click("#export");
      expect(find<HTMLInputElement>(skipSwitch).disabled).toBe(true);
      if (!skip) {
        await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
        expect(find(".gui-confirm[open] .gui-heading").textContent).toBe("部分再エンコードの確認");
        expect(find(".gui-confirm[open] .gui-message").textContent).toContain("必要な部分だけ");
        expect(find(".gui-confirm[open] > ul").textContent).toBe("音声の欠損を無音で補完：2区間");
        expect(find(".gui-confirm[open] details").textContent).toContain(partial.reason);
        expect(find(".gui-confirm[open] details li").textContent).toBe(partial.changes[0]);
        expect(confirmationSounds()).toHaveLength(playSound ? 1 : 0);
        click(".gui-confirm[open] summary");
        expect(exportCalls()).toHaveLength(0);
        click(".gui-confirm[open] .gui-primary");
      }

      const notice = await vi.waitFor(() => find<HTMLDialogElement>(".gui-notice[open]"));
      expect(show).toHaveBeenCalledTimes(skip ? 1 : 2);
      expect(notice.querySelector(".gui-heading")?.textContent).toBe("書き出しエラー");
      expect(notice.querySelector(".gui-message")?.textContent).toBe(
        "再エンコード後の検証に失敗しました。追加の再エンコードは行わず、書き出しを中断しました。",
      );
      const details = find<HTMLDetailsElement>(".gui-notice[open] details");
      expect(details.open).toBe(false);
      expect(details.querySelector("summary")?.textContent).toBe("詳細");
      expect(details.textContent).toContain(verificationFailure);
      expect(Array.from(notice.querySelectorAll("button"), (button) => button.textContent)).toEqual(
        ["閉じる"],
      );
      expect(document.activeElement).toBe(notice.querySelector("footer button"));
      expect(find("#task-progress").hidden).toBe(true);
      expect(dialog("result").open).toBe(false);
      expect(exportCalls()).toEqual([
        ["export_video", expect.objectContaining({ partial: true, reencode: false, playSound })],
      ]);

      click(".gui-notice[open] button");
      await vi.waitFor(() => expect(find<HTMLButtonElement>("#export").disabled).toBe(false));
      expect(find<HTMLInputElement>(skipSwitch).disabled).toBe(false);
      expect(confirmationSounds()).toHaveLength(!skip && playSound ? 1 : 0);
      expect(invoke).not.toHaveBeenCalledWith("trash_export_sources");
      expect(invoke).not.toHaveBeenCalledWith("dismiss_export_result");
      click("#export");
      if (!skip) {
        await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
        click(".gui-confirm[open] .gui-primary");
      }
      await vi.waitFor(() => expect(dialog("result").open).toBe(true));
      const preparations = invoke.mock.calls.filter(([command]) => command === "prepare_export");
      expect(preparations.map(([, args]) => args?.clips)).toEqual([untrimmedClips, untrimmedClips]);
      expect(confirmationSounds()).toHaveLength(!skip && playSound ? 2 : 0);
      expect(exportCalls()).toHaveLength(2);
      expect(exportCalls().at(-1)).toEqual([
        "export_video",
        expect.objectContaining({ partial: true, reencode: false, playSound }),
      ]);
      click("#keep-sources");
      await expectKept();
    },
  );
});

describe("operation progress and cancellation", () => {
  function escape(repeat = false): boolean {
    return (document.activeElement ?? document).dispatchEvent(
      new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true, repeat }),
    );
  }

  function suspend(command: string): {
    readonly operationId: unknown;
    progress: (value: unknown) => void;
    finish: (value: unknown) => void;
    fail: (error: string) => void;
  } {
    let args: Record<string, unknown> | undefined;
    let finish!: (value: unknown) => void;
    let fail!: (error: string) => void;
    const pending = new Promise<unknown>((resolve, reject) => {
      finish = resolve;
      fail = reject;
    });
    responses.set(command, (parameters) => {
      args = parameters;
      return pending;
    });
    return {
      get operationId() {
        return args?.operationId;
      },
      progress(value) {
        const channel = args?.progress as { onmessage: (update: unknown) => void } | undefined;
        if (!channel) throw new Error(`Missing progress channel for ${command}`);
        channel.onmessage(value);
      },
      finish,
      fail,
    };
  }

  const scanProgress = {
    stage: "scan",
    index: 1,
    count: 2,
    name: "first.mp4",
    processed: 0.5,
    duration: 2,
    scanned: 0.5,
    total: 4,
  };
  const emptyScan = { clips: [{ id: 0, ranges: [] }] };

  it("locks every checkbox during scans and restores the primary color only on selected rows", async () => {
    const style = document.createElement("style");
    style.textContent = ["src/lib/tauri-gui.css", "src/styles.css"]
      .map((path) => readFileSync(path, "utf8"))
      .join("\n");
    document.body.append(style);
    const checks = [...document.querySelectorAll<HTMLInputElement>("#clips input")];
    const selection = () => checks.map((check) => check.checked);
    const colors = () => checks.map((check) => getComputedStyle(check).backgroundColor);
    const primary = getComputedStyle(find("#scan-caps")).backgroundColor;
    const unchecked = getComputedStyle(find("#clips input:not(:checked)")).backgroundColor;
    expect(unchecked).not.toBe(primary);
    for (const error of [null, "operation_cancelled", "スキャン失敗", null]) {
      const scan = suspend("scan_caps");
      click("#scan-caps");
      expect(checks.every((check) => check.disabled)).toBe(true);
      expect(colors()).not.toContain(primary);
      for (const check of checks) check.click();
      expect(selection()).toEqual([true, true, false]);
      if (error) scan.fail(error);
      else scan.finish(emptyScan);
      await vi.waitFor(() => expect(find<HTMLButtonElement>("#scan-caps").disabled).toBe(false));
      expect(checks.every((check) => check.isConnected && !check.disabled)).toBe(true);
      expect(selection()).toEqual([true, true, false]);
      expect(colors()).toEqual([primary, primary, unchecked]);
    }
    click(".clip-row:first-child input");
    click(".clip-row:last-child input");
    expect(selection()).toEqual([false, true, true]);
    expect(colors()).toEqual([unchecked, primary, primary]);
    expect(
      [...document.querySelectorAll<HTMLElement>(".order-card")].map((card) => card.dataset.clip),
    ).toEqual(["1", "2"]);
  });

  it("cancels a refresh by operation ID without replacing the edited list", async () => {
    click("#add-range");
    const player = find<HTMLVideoElement>("#player");
    player.currentTime = 1;
    const refresh = find<HTMLButtonElement>("#refresh-folder");
    const pending = suspend("refresh_folder");
    responses.set("cancel_operation", () => "cancelling");
    refresh.click();
    click(".gui-confirm[open] .gui-primary");
    expect(pending.operationId).toEqual(expect.any(String));
    pending.progress({ stage: "step", label: "動画一覧を更新中", detail: "" });
    expect(find("#progress-detail").hidden).toBe(true);
    expect(document.activeElement).toBe(find("#progress-bar"));
    expect(find("#progress-bar").hasAttribute("value")).toBe(false);
    expect(find("#progress-label").textContent).toContain("動画一覧を更新中");
    expect(escape()).toBe(false);
    expect(dialog("confirm").getAttribute("aria-label")).toBe("動画一覧の更新を中止しますか？");
    expect(find(".gui-confirm[open] [autofocus]").textContent).toBe("続ける");
    expect(stopButton()?.textContent).toBe("中止する");
    click(".gui-confirm[open] .gui-danger");
    expect(invoke).toHaveBeenCalledWith("cancel_operation", { operationId: pending.operationId });
    expect(refresh.disabled).toBe(true);
    pending.fail("operation_cancelled");
    await vi.waitFor(() => expect(refresh.disabled).toBe(false));
    expect(document.querySelector("dialog[open]")).toBeNull();
    expect(find("#task-progress").hidden).toBe(true);
    expect(document.querySelectorAll("#clips input:checked")).toHaveLength(2);
    expect(find("#apply-state").textContent).toBe("除外未適用");
    expect(find("#range-controls").hidden).toBe(false);
    expect(player.currentTime).toBe(1);
  });

  it("can cancel a post-export refresh without cancelling the saved result", async () => {
    const pending = suspend("refresh_after_export");
    responses.set("cancel_operation", () => "cancelling");
    await saveSuccessfully();
    click("#keep-sources");
    await vi.waitFor(() => expect(pending.operationId).toEqual(expect.any(String)));
    expect(find<HTMLButtonElement>("#refresh-folder").disabled).toBe(true);
    pending.progress({ stage: "step", label: "動画一覧を更新中", detail: "" });
    expect(escape()).toBe(false);
    click(".gui-confirm[open] .gui-danger");
    expect(invoke).toHaveBeenCalledWith("cancel_operation", { operationId: pending.operationId });
    pending.fail("operation_cancelled");
    await expectKept();
    expect(find("#status").textContent).toContain("動画一覧の更新を中止");
    expect(find("#progress-label").textContent).toBe("書き出しました。");
    expect(document.querySelectorAll("#clips input:checked")).toHaveLength(2);
  });

  it("shows scan targets before the first sample and keeps measured progress across clips", async () => {
    const scan = suspend("scan_caps");
    click("#scan-caps");
    expect(find<HTMLButtonElement>("#refresh-folder").disabled).toBe(true);
    expect(find("#progress-label").textContent).toContain("スキャン");
    expect(find("#progress-detail").textContent).toContain("2本");
    expect(find("#progress-bar").hasAttribute("value")).toBe(false);
    scan.progress({ ...scanProgress, processed: null, scanned: null });
    expect(find("#progress-detail").textContent).toContain("1 / 2 本目：first.mp4");
    expect(find("#progress-percent").textContent).toBe("");
    scan.progress(scanProgress);
    expect(find("#progress-percent").textContent).toBe("12%");
    scan.progress({
      stage: "timed",
      label: "読み取りエラー後の映像の時刻を確認中",
      detail: "first.mp4",
      processed: 1,
      duration: 2,
    });
    expect(find("#progress-label").textContent).toContain("読み取りエラー後");
    expect(find("#progress-percent").textContent).toBe("50%");
    scan.progress({ ...scanProgress, index: 2, name: "second.mp4", processed: null, scanned: 2 });
    expect(find("#progress-detail").textContent).toContain("2 / 2 本目：second.mp4");
    expect(find("#progress-detail").textContent).toContain("合計 00:00:02.00 / 00:00:04.00");
    expect(find("#progress-percent").textContent).toBe("50%");
    scan.fail("スキャン失敗");
    await vi.waitFor(() => expect(find("#status").textContent).toBe("スキャン失敗"));
    expect(find("#task-progress").hidden).toBe(true);
  });

  it("distinguishes counted and unmeasured work from approval before and during export", async () => {
    toggleSettings(soundSwitch);
    const prompts: (HTMLDialogElement | null)[] = [];
    responses.set("play_confirmation_sound", () => {
      prompts.push(document.querySelector<HTMLDialogElement>(".gui-confirm[open]"));
    });
    const preparation = suspend("prepare_export");
    const exporting = suspend("export_video");
    click("#export");
    const check = {
      stage: "counted",
      label: "映像を検査中",
      detail: "first.mp4",
      completed: 4,
      total: 12,
      unit: "区間",
    };
    preparation.progress(check);
    expect(find("#progress-label").textContent).toBe(check.label);
    expect(find("#progress-percent").textContent).toBe("33%");
    expect(find(".progress-heading").textContent.trim().split(/\s+/)).toEqual([check.label, "33%"]);
    expect(find("#progress-bar").getAttribute("value")).toBe("33");
    expect(find("#progress-detail").textContent).toContain("12区間のうち4区間完了");
    expect(find("#progress-detail").textContent).toContain("first.mp4");
    preparation.progress({
      stage: "step",
      label: "音声を確認中",
      detail: "2 / 2 本目：second.mp4",
    });
    expect(find("#progress-label").textContent).toBe("音声を確認中");
    expect(find("#progress-detail").textContent).toBe("2 / 2 本目：second.mp4");
    expect(find("#progress-percent").textContent).toBe("");
    expect(find(".progress-heading").textContent.trim()).toBe("音声を確認中");
    expect(find("#progress-bar").hasAttribute("value")).toBe(false);
    preparation.finish({ reencode: null });
    await vi.waitFor(() => expect(exporting.operationId).toEqual(expect.any(String)));
    expect(find<HTMLButtonElement>("#refresh-folder").disabled).toBe(true);
    exporting.progress({ ...check, completed: 7 });
    expect(find("#progress-percent").textContent).toBe("58%");
    expect(confirmationSounds()).toHaveLength(0);
    exporting.finish({ retry });
    await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
    expect(prompts).toEqual([dialog("confirm")]);
    expect(find("#task-progress").hidden).toBe(true);
    expect(find("#status").textContent).toContain("確認待ち");
    click(".gui-confirm[open] [autofocus]");
    await vi.waitFor(() => expect(find("#status").textContent).toBe("書き出しを取り消しました。"));
    expect(confirmationSounds()).toHaveLength(1);
    expect(invoke.mock.calls.filter(([name]) => name === "export_video")).toHaveLength(1);
  });

  it("shows measured time within a long clip and never reports completion if saving fails", async () => {
    toggleSettings(soundSwitch);
    trimOneClip();
    const preparation = suspend("prepare_export");
    const exporting = suspend("export_video");
    await beginSave();
    preparation.progress({
      stage: "timed",
      label: "映像を検査中",
      detail: "first.mp4",
      processed: 900,
      duration: 3600,
    });
    expect(find("#progress-label").textContent).toBe("映像を検査中");
    expect(find("#progress-percent").textContent).toBe("25%");
    expect(find("#progress-detail").textContent).toContain("00:15:00.00 / 01:00:00.00");
    preparation.finish({ reencode: retry });
    await vi.waitFor(() => expect(exporting.operationId).toEqual(expect.any(String)));
    for (const [stage, label] of [
      ["encode", "エンコード中"],
      ["concat", "動画を連結中"],
    ]) {
      exporting.progress({ stage, processed: null, duration: 3600 });
      expect(find("#progress-label").textContent).toBe(label);
      expect(find("#progress-detail").textContent).toContain("first.mp4");
      expect(find("#progress-detail").textContent).toContain("全01:00:00.00");
      expect(find("#progress-percent").textContent).toBe("");
      expect(find("#progress-bar").hasAttribute("value")).toBe(false);
      exporting.progress({ stage, processed: 1800, duration: 3600, detail: "3 / 4 区間目" });
      expect(find("#progress-percent").textContent).toBe("50%");
      expect(find("#progress-detail").textContent).toContain("3 / 4 区間目");
    }
    exporting.progress({ stage: "verify" });
    expect(find("#progress-label").textContent).toBe("出力を検証中");
    expect(find("#progress-percent").textContent).toBe("");
    exporting.progress({
      stage: "timed",
      label: "出力を検証中",
      detail: "",
      processed: 3600,
      duration: 3600,
    });
    expect(find("#progress-percent").textContent).toBe("99%");
    exporting.progress({ stage: "save" });
    expect(find("#task-progress").hidden).toBe(true);
    expect(find("#status").textContent).toBe("出力を確定中…");
    exporting.fail("保存失敗");
    await vi.waitFor(() => expect(find("#status").textContent).toBe("保存失敗"));
    expect(invoke).toHaveBeenCalledWith(
      "export_video",
      expect.objectContaining({ playSound: true }),
    );
    expect(confirmationSounds()).toHaveLength(0);
    expect(find("#task-progress").hidden).toBe(true);
    expect(find("#progress-percent").textContent).not.toBe("100%");
    expect(dialog("result").open).toBe(false);
  });

  it("dismisses a conversion prompt on Escape without starting or cancelling an export", async () => {
    responses.set("prepare_export", () => ({ reencode: retry }));
    click("#export");
    await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
    expect(escape()).toBe(false);
    await vi.waitFor(() => expect(find<HTMLButtonElement>("#export").disabled).toBe(false));
    expect(document.querySelector("dialog[open]")).toBeNull();
    expect(invoke).not.toHaveBeenCalledWith("export_video", expect.anything());
    expect(invoke).not.toHaveBeenCalledWith("cancel_operation", expect.anything());
  });

  it("preserves the GPU choice when the CPU fallback is cancelled", async () => {
    const pending = suspend("export_video");
    responses.set("prepare_export", () => ({ reencode: retry }));
    responses.set("cancel_operation", () => "cancelling");
    click("#export");
    await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
    click(".gui-confirm[open] .gui-primary");
    await vi.waitFor(() => expect(pending.operationId).toEqual(expect.any(String)));
    pending.progress({ stage: "encode", processed: 3, duration: 4 });
    expect(find("#progress-label").textContent).toBe("エンコード中");
    expect(find("#progress-percent").textContent).toBe("75%");
    pending.progress({ stage: "gpu_unavailable", reason: "GPUエラー", retry: true });
    expect(find("#progress-label").textContent).toBe("CPUに切り替え中");
    expect(find("#progress-percent").textContent).toBe("");
    expect(find("#progress-detail").textContent).toBe("GPUエラー");
    pending.progress({ stage: "encode", processed: 1, duration: 4 });
    expect(find("#progress-label").textContent).toBe("CPUで再処理中");
    expect(find("#progress-percent").textContent).toBe("25%");
    escape();
    click(".gui-confirm[open] .gui-danger");
    pending.fail("operation_cancelled");
    await vi.waitFor(() => expect(find("#status").textContent).toBe("中止しました。"));
    expect(find<HTMLInputElement>("#settings-use-gpu").disabled).toBe(false);
    expect(find<HTMLInputElement>("#settings-use-gpu").checked).toBe(true);
  });

  it("retries a single trim automatically and still offers cancellation during full conversion", async () => {
    toggleSettings(soundSwitch);
    trimOneClip();
    const show = vi.spyOn(HTMLDialogElement.prototype, "showModal");
    const copy = suspend("export_video");
    await beginSave();
    await vi.waitFor(() => expect(copy.operationId).toEqual(expect.any(String)));

    const partial = suspend("export_video");
    copy.finish({ retry: { ...retry, kind: "partial" } });
    await vi.waitFor(() => expect(partial.operationId).toEqual(expect.any(String)));
    partial.progress({ stage: "gpu_unavailable", reason: "GPUエラー", retry: true });
    expect(find("#progress-detail").textContent).toBe("GPUエラー");
    partial.progress({ stage: "encode", processed: 0.5, duration: 1 });
    expect(find("#progress-label").textContent).toBe("CPUで再処理中");

    const full = suspend("export_video");
    const reason = "部分再エンコード後のつなぎ目を検証できませんでした。";
    partial.finish({ retry: { ...retry, reason }, gpuUnavailable: "GPUエラー" });
    await vi.waitFor(() => expect(full.operationId).toEqual(expect.any(String)));
    full.progress({ stage: "step", label: "保存先を確認中", detail: "" });
    full.progress({ stage: "gpu_unavailable", reason: "GPUエラー", retry: false });
    full.progress({ stage: "encode", processed: 0.5, duration: 1 });
    expect(find("#progress-label").textContent).toBe("CPUでエンコード中");
    expect(find("#progress-percent").textContent).toBe("50%");
    expect(find("#status").hidden).toBe(false);
    expect(find("#status").textContent).toContain("全体の再エンコード");
    expect(find("#status").textContent).toContain(reason);
    expect(invoke.mock.calls.filter(([command]) => command === "export_video")).toEqual([
      ["export_video", expect.objectContaining({ partial: false, reencode: false })],
      ["export_video", expect.objectContaining({ partial: true, reencode: false })],
      ["export_video", expect.objectContaining({ partial: false, reencode: true })],
    ]);
    expect(show).not.toHaveBeenCalled();
    expect(confirmationSounds()).toHaveLength(0);

    expect(escape()).toBe(false);
    expect(find(".gui-confirm[open] .gui-heading").textContent).toContain("全体の再エンコード");
    click(".gui-confirm[open] [autofocus]");
    const videoProcessing = "GPUエラーのため CPU（libx264）に切り替えました。";
    full.finish({ ...result, sources: ["first.mp4"], videoProcessing });
    await vi.waitFor(() => expect(dialog("result").open).toBe(true));
    expect(find("#result-video-processing").textContent).toBe(videoProcessing);
    expect(find("#status").hidden).toBe(true);
    click("#keep-sources");
    await expectKept();
  });

  it("opens a safely focused confirmation and continues scanning on Esc, close, or Continue", async () => {
    const scan = suspend("scan_caps");

    expect(escape()).toBe(true);
    click("#scan-caps");
    expect(escape()).toBe(true);
    scan.progress(scanProgress);
    expect(escape()).toBe(false);
    const modal = dialog("confirm");
    expect(find(".gui-confirm[open] .gui-heading").textContent).toContain(
      "レンズキャップ区間のスキャン",
    );
    expect(document.activeElement).toBe(find(".gui-confirm[open] [autofocus]"));
    expect(escape(true)).toBe(false);
    expect(modal.open).toBe(true);

    expect(escape()).toBe(false);
    expect(modal.open).toBe(false);
    expect(document.activeElement).toBe(find("#progress-bar"));
    expect(escape(true)).toBe(false);
    expect(modal.open).toBe(false);
    escape();
    dialog("confirm").close();
    escape();
    click(".gui-confirm[open] [autofocus]");
    expect(stopButton()).toBeNull();
    expect(invoke).not.toHaveBeenCalledWith("cancel_operation", expect.anything());

    scan.finish(emptyScan);
    await vi.waitFor(() => expect(find("#progress-label").textContent).toContain("検出しました"));
    expect(escape()).toBe(true);
  });

  it("restores keyboard cancellation after a failed stop request", async () => {
    const scan = suspend("scan_caps");
    const stop = suspend("cancel_operation");
    click("#scan-caps");
    scan.progress(scanProgress);
    escape();
    click(".gui-confirm[open] .gui-danger");
    // jsdom does not blur the progress bar when its container becomes hidden.
    find("#progress-bar").blur();
    stop.fail("IPC failed");
    await vi.waitFor(() => expect(find("#status").textContent).toContain("IPC failed"));
    expect(document.activeElement).toBe(find("#progress-bar"));
    expect(escape()).toBe(false);
    expect(dialog("confirm").open).toBe(true);
    escape();
    scan.finish(emptyScan);
    await vi.waitFor(() => expect(find("#progress-label").textContent).toContain("検出しました"));
  });

  it("waits for scan cleanup, keeps the applied exclusions, and allows a fresh scan", async () => {
    responses.set("scan_caps", () => ({
      clips: [{ id: 0, ranges: [{ start: 0, end: 1 }], unscanned: [{ start: 1.9, end: 2 }] }],
    }));
    const scanButton = find<HTMLButtonElement>("#scan-caps");
    scanButton.click();
    await vi.waitFor(() => expect(scanButton.disabled).toBe(false));
    click("#apply-edits");
    await vi.waitFor(() => expect(find("#apply-state").textContent).toContain("除外適用済み"));
    const options = find("#range-picker").innerHTML;

    const scan = suspend("scan_caps");
    responses.set("cancel_operation", () => "cancelling");
    scanButton.click();
    scan.progress(scanProgress);
    escape();
    click(".gui-confirm[open] .gui-danger");
    expect(invoke).toHaveBeenCalledWith("cancel_operation", { operationId: scan.operationId });
    expect(find("#status").textContent).toBe("中止中…");
    scan.progress({ ...scanProgress, index: 2 });
    expect(find("#task-progress").hidden).toBe(true);
    expect(scanButton.disabled).toBe(true);

    scan.fail("operation_cancelled");
    await vi.waitFor(() => expect(scanButton.disabled).toBe(false));
    expect(find("#status").textContent).toBe("中止しました。");
    expect(find("#apply-state").textContent).toContain("除外適用済み");
    expect(find("#range-picker").innerHTML).toBe(options);

    const restarted = suspend("scan_caps");
    scanButton.click();
    expect(restarted.operationId).not.toBe(scan.operationId);
    expect(invoke).toHaveBeenLastCalledWith(
      "scan_caps",
      expect.objectContaining({ ids: [0, 1], operationId: restarted.operationId }),
    );
    restarted.finish(emptyScan);
    await vi.waitFor(() => expect(scanButton.disabled).toBe(false));
    expect(find("#progress-label").textContent).toBe("0件のキャップ候補を検出しました。");
  });

  it("leaves the native save dialog alone and allows cancellation during export preparation", async () => {
    const preparation = suspend("prepare_export");
    responses.set("cancel_operation", () => "cancelling");
    click("#export");
    preparation.progress({ stage: "select_destination" });
    expect(find("#status").textContent).toContain("保存先の確認待ち");
    expect(find("#task-progress").hidden).toBe(true);
    expect(escape()).toBe(true);
    expect(stopButton()).toBeNull();

    preparation.progress({ stage: "step", label: "保存先を確認中", detail: "" });
    expect(find("#status").hidden).toBe(true);
    expect(find("#task-progress").hidden).toBe(false);
    expect(escape()).toBe(false);
    expect(find(".gui-confirm[open] .gui-heading").textContent).toContain("書き出しの準備");
    click(".gui-confirm[open] .gui-danger");
    preparation.fail("operation_cancelled");
    await vi.waitFor(() => expect(find("#status").textContent).toBe("中止しました。"));
    expect(invoke).toHaveBeenCalledWith("cancel_operation", {
      operationId: preparation.operationId,
    });
    expect(invoke).not.toHaveBeenCalledWith("export_video", expect.anything());
  });

  it.each([
    ["copy", "再エンコードなしの連結"],
    ["partial", "部分再エンコード"],
    ["full", "全体の再エンコード"],
  ])(
    "continues, cancels, and retries a %s export without discarding selected clips",
    async (mode, name) => {
      const exportRun = suspend("export_video");
      responses.set("cancel_operation", () => "cancelling");
      responses.set("prepare_export", () => ({
        reencode: mode === "copy" ? null : { ...retry, kind: mode },
      }));
      const startExport = async (): Promise<void> => {
        click("#export");
        if (mode !== "copy") {
          await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
          expect(stopButton()).toBeNull();
          click(".gui-confirm[open] .gui-primary");
        }
      };
      await startExport();
      await vi.waitFor(() => expect(exportRun.operationId).toEqual(expect.any(String)));
      exportRun.progress({
        stage: mode === "copy" ? "concat" : "encode",
        processed: 1,
        duration: 4,
      });
      expect(escape()).toBe(false);
      expect(find(".gui-confirm[open] .gui-heading").textContent).toContain(name);
      click(".gui-confirm[open] [autofocus]");
      expect(stopButton()).toBeNull();
      expect(invoke).not.toHaveBeenCalledWith("cancel_operation", expect.anything());

      escape();
      click(".gui-confirm[open] .gui-danger");
      expect(invoke).toHaveBeenCalledWith("cancel_operation", {
        operationId: exportRun.operationId,
      });
      exportRun.fail("operation_cancelled");
      await vi.waitFor(() => expect(find("#status").textContent).toBe("中止しました。"));
      expect(dialog("result").open).toBe(false);
      expect(invoke).not.toHaveBeenCalledWith("trash_export_sources");

      responses.set("export_video", () => result);
      await startExport();
      await vi.waitFor(() => expect(dialog("result").open).toBe(true));
      const preparations = invoke.mock.calls.filter(([command]) => command === "prepare_export");
      expect(preparations.map(([, args]) => args?.clips)).toEqual([untrimmedClips, untrimmedClips]);
      click("#keep-sources");
      await expectKept();
    },
  );

  it.each(["progress", "response"])(
    "shows finalization when saving wins a cancellation race (%s)",
    async (notification) => {
      const exportRun = suspend("export_video");
      responses.set("cancel_operation", () => "finalizing");
      click("#export");
      await vi.waitFor(() => expect(exportRun.operationId).toEqual(expect.any(String)));
      exportRun.progress({ stage: "verify" });
      escape();
      if (notification === "progress") {
        const stale = find(".gui-confirm[open] .gui-danger");
        exportRun.progress({ stage: "save" });
        stale.click();
        expect(invoke).not.toHaveBeenCalledWith("cancel_operation", expect.anything());
      } else {
        click(".gui-confirm[open] .gui-danger");
        expect(invoke).toHaveBeenCalledWith("cancel_operation", {
          operationId: exportRun.operationId,
        });
      }
      await vi.waitFor(() => expect(find("#status").textContent).toBe("出力を確定中…"));
      expect(escape()).toBe(true);
      expect(stopButton()).toBeNull();

      exportRun.finish(result);
      await vi.waitFor(() => expect(dialog("result").open).toBe(true));
      expect(find("#status").hidden).toBe(true);
      expect(find("#progress-label").textContent).toBe("書き出しました。");
      expect(find("#progress-percent").textContent).toBe("100%");
      click("#keep-sources");
      await expectKept();
    },
  );

  it("closes the confirmation if the task finishes while it is open", async () => {
    const scan = suspend("scan_caps");
    click("#scan-caps");
    scan.progress(scanProgress);
    escape();
    const stale = find(".gui-confirm[open] .gui-danger");
    scan.finish(emptyScan);
    await vi.waitFor(() => expect(stopButton()).toBeNull());
    expect(find("#progress-label").textContent).toBe("0件のキャップ候補を検出しました。");

    const next = suspend("scan_caps");
    click("#scan-caps");
    next.progress(scanProgress);
    stale.click();
    expect(invoke).not.toHaveBeenCalledWith("cancel_operation", expect.anything());
    next.finish(emptyScan);
    await vi.waitFor(() => expect(find<HTMLButtonElement>("#scan-caps").disabled).toBe(false));
  });
});

describe("export cleanup confirmation", () => {
  it("keeps manual order, preview and unchecked edits when output shifts the rows", async () => {
    find(".order-card").dispatchEvent(
      new KeyboardEvent("keydown", { key: "ArrowRight", altKey: true }),
    );
    click(".clip-row:last-child input");
    click(".clip-row:last-child button");
    click("#add-range");
    click(".clip-row:last-child input");
    const player = find<HTMLVideoElement>("#player");
    player.currentTime = 1;
    await saveSuccessfully();
    expect(invoke).not.toHaveBeenCalledWith("refresh_after_export", expect.anything());
    click("#keep-sources");
    await expectKept();
    expect(document.querySelector("dialog[open]")).toBeNull();
    expect(find(".clip-target").title).toBe("merged.mp4");
    expect(
      [...document.querySelectorAll<HTMLInputElement>("#clips input")].map(
        (input) => input.checked,
      ),
    ).toEqual([false, true, true, false]);
    expect(
      [...document.querySelectorAll<HTMLElement>(".order-card")].map((row) => row.dataset.clip),
    ).toEqual(["1", "0"]);
    expect(find("#preview-name").textContent).toBe("unselected.mp4");
    expect(player.currentTime).toBe(1);
    click("#refresh-folder");
    expect(dialog("confirm").open).toBe(true);
    click(".gui-confirm[open] [autofocus]");
    click(".clip-row:last-child input");
    expect(find("#apply-state").textContent).toBe("除外未適用");
    click("#apply-edits");
    expect(invoke).toHaveBeenLastCalledWith("apply_edits", {
      clips: [
        untrimmedClips[1],
        untrimmedClips[0],
        { id: 2, exclusions: [{ kind: "manual", start: 0, end: 2 }] },
      ],
    });
  });

  it("does not transfer the active clip's edits to a same-name replacement", async () => {
    trimOneClip();
    responses.set("refresh_after_export", () => ({ clips: [video(4, "first.mp4")], warnings: [] }));
    await saveSuccessfully();
    click("#keep-sources");
    await expectKept();
    expect(document.querySelector(".order-card, #clips input:checked")).toBeNull();
    expect(invoke).toHaveBeenCalledWith("preview_path", {
      id: 4,
      proxy: false,
      tools: { ffmpeg: "", ffprobe: "" },
    });
    expect(find("#player").getAttribute("src")).toContain("?folder=2");
    click(".clip-row input");
    expect(find("#apply-state").textContent).toBe("除外区間なし");
    expect(find<HTMLButtonElement>("#export").disabled).toBe(true);
  });

  it("removes missing videos from the preview and order after all moves fail", async () => {
    responses.set("trash_export_sources", () => ({
      movedIds: [],
      failures: result.sources.map((name) => ({ name, reason: "見つかりません" })),
    }));
    responses.set("refresh_after_export", () => ({ clips: [], warnings: [] }));
    await saveSuccessfully();
    click("#trash-sources");
    await vi.waitFor(() => expect(find("#result-trash-report").hidden).toBe(false));
    expect(invoke).not.toHaveBeenCalledWith("refresh_after_export", expect.anything());
    click("#keep-sources");
    await vi.waitFor(() => expect(find("#library-empty").hidden).toBe(false));
    expect(document.querySelector(".order-card, .clip-row")).toBeNull();
    expect(find("#preview-name").textContent).toBe("");
    expect(find("#player").hasAttribute("src")).toBe(false);
    expect(find<HTMLButtonElement>("#export").disabled).toBe(true);
  });

  it("keeps confirmed moves on refresh failure and allows a manual retry", async () => {
    responses.set("trash_export_sources", () => ({ movedIds: [0, 1], failures: [] }));
    responses.set("refresh_after_export", () => {
      throw new Error("接続切れ");
    });
    responses.set("refresh_folder", () => ({ root, clips: [output], warnings: [] }));
    await saveSuccessfully();
    click("#trash-sources");
    await vi.waitFor(() => expect(find(".gui-notice[open]").textContent).toContain("接続切れ"));
    expect(find(".gui-notice[open]").textContent).toContain("書き出しは完了");
    expect(find("#progress-label").textContent).toBe("書き出しました。");
    expect(find("#preview-name").textContent).toBe("unselected.mp4");
    expect(document.querySelectorAll(".clip-row")).toHaveLength(1);
    click(".gui-notice[open] [autofocus]");
    click("#refresh-folder");
    await vi.waitFor(() => expect(find(".clip-target").title).toBe("merged.mp4"));
  });

  it("shows confirmed changes and reports unavailable clips separately from export", async () => {
    responses.set("refresh_after_export", () => ({
      clips: [output, ...original],
      warnings: ["unselected.mp4 を確認できません"],
    }));
    await saveSuccessfully();
    dialog("result").close();
    await expectKept();
    expect(find(".gui-notice[open]").textContent).toContain("unselected.mp4 を確認できません");
    expect(find("#progress-label").textContent).toBe("書き出しました。");
    expect(find(".clip-target").title).toBe(output.relativePath);
    expect(document.querySelectorAll("#clips input:checked")).toHaveLength(2);
  });

  it.each(["unchanged", "selection", "order", "exclusion"])(
    "checks for unsaved changes before refreshing after an export (%s)",
    async (edit) => {
      await saveSuccessfully();
      click("#keep-sources");
      await expectKept();
      responses.set("refresh_folder", () => ({ root, clips: [], warnings: [] }));
      if (edit === "selection") click(".clip-row:last-child input");
      if (edit === "order") {
        find(".order-card").dispatchEvent(
          new KeyboardEvent("keydown", { key: "ArrowRight", altKey: true }),
        );
      }
      if (edit === "exclusion") click("#add-range");
      click("#refresh-folder");
      if (edit === "unchanged") {
        expect(document.querySelector("dialog[open]")).toBeNull();
        await vi.waitFor(() => expect(find("#library-empty").hidden).toBe(false));
        expect(invoke).toHaveBeenCalledWith("refresh_folder", expect.anything());
      } else {
        expect(dialog("confirm").getAttribute("aria-label")).toBe("動画一覧を更新しますか？");
        click(".gui-confirm[open] [autofocus]");
        expect(invoke).not.toHaveBeenCalledWith("refresh_folder", expect.anything());
      }
    },
  );

  it("lists the saved export's original files and defaults to keeping them", async () => {
    await saveSuccessfully();
    expect(find("#result-path").textContent).toBe(result.path);
    expect(find("#result-count").textContent).toContain("2件");
    expect(
      [...document.querySelectorAll("#result-files li")].map((row) => row.textContent),
    ).toEqual(result.sources);
    expect(document.activeElement).toBe(find("#keep-sources"));
    click("#keep-sources");
    await expectKept();
  });

  it("keeps the files when the dialog is dismissed without choosing an action", async () => {
    await saveSuccessfully();
    const accepted = dialog("result").dispatchEvent(new Event("cancel", { cancelable: true }));
    expect(accepted).toBe(true);
    dialog("result").close();
    await expectKept();
  });

  it("shows the saved path when post-export actions are unavailable", async () => {
    responses.set("export_video", () => ({ ...result, postExportActions: false }));

    await saveSuccessfully();

    expect(find("#result-path").textContent).toBe(result.path);
    expect(find("#open-result").hidden).toBe(true);
    expect(find("#trash-sources").hidden).toBe(true);
    expect(find("#result-trash-prompt").hidden).toBe(true);
    expect(find("#keep-sources").textContent).toBe("OK");
    click("#keep-sources");
    await expectKept();
  });

  it.each([true, false])(
    "leaves the confirmation open after player launch (success: %s)",
    async (success) => {
      if (!success) {
        responses.set("open_exported_video", () => {
          throw new Error("既定のプレイヤーがありません");
        });
      }
      await saveSuccessfully();
      click("#open-result");
      await vi.waitFor(() => expect(find<HTMLButtonElement>("#open-result").disabled).toBe(false));
      expect(invoke).toHaveBeenCalledWith("open_exported_video");
      expect(dialog("result").open).toBe(true);
      expect(find("#result-error").hidden).toBe(success);
      if (!success)
        expect(find("#result-error").textContent).toContain("既定のプレイヤーがありません");
      click("#keep-sources");
      await expectKept();
    },
  );

  it("moves the files only on confirmation and leaves unselected clips in the library", async () => {
    responses.set("trash_export_sources", () => ({ movedIds: [0, 1], failures: [] }));
    responses.set("refresh_after_export", () => ({
      clips: [output, ...original.slice(2)],
      warnings: [],
    }));
    await saveSuccessfully();
    expect(invoke).not.toHaveBeenCalledWith("trash_export_sources");
    click("#trash-sources");
    await vi.waitFor(() => expect(find<HTMLButtonElement>("#refresh-folder").disabled).toBe(false));
    expect(dialog("result").open).toBe(false);
    expect(invoke.mock.calls.filter(([command]) => command === "trash_export_sources")).toEqual([
      ["trash_export_sources"],
    ]);
    expect(find("#status").textContent).toContain("2件");
    expect(
      [...document.querySelectorAll<HTMLButtonElement>(".clip-target")].map((row) => row.title),
    ).toEqual(["merged.mp4", "unselected.mp4"]);
  });

  it("shows the remaining file and reason when only some moves succeed", async () => {
    responses.set("refresh_after_export", () => ({
      clips: [output, ...original.slice(1)],
      warnings: [],
    }));
    responses.set("trash_export_sources", () => ({
      movedIds: [0],
      failures: [{ name: "subfolder/second.mp4", reason: "アクセスが拒否されました" }],
    }));
    await saveSuccessfully();
    click("#trash-sources");
    await vi.waitFor(() => expect(find("#result-trash-report").hidden).toBe(false));
    expect(dialog("result").open).toBe(true);
    expect(find("#result-trash-summary").textContent).toContain("1件を移せませんでした");
    expect(find("#result-trash-failures li").textContent).toBe(
      "subfolder/second.mp4：アクセスが拒否されました",
    );
    expect(
      [...document.querySelectorAll<HTMLButtonElement>(".clip-target")].map((row) => row.title),
    ).toEqual(["subfolder/second.mp4", "unselected.mp4"]);
    expect(find("#trash-sources").hidden).toBe(true);
    expect(invoke).not.toHaveBeenCalledWith("refresh_after_export", expect.anything());
    click("#keep-sources");
    expect(dialog("result").open).toBe(false);
    await vi.waitFor(() => expect(find<HTMLButtonElement>("#refresh-folder").disabled).toBe(false));
    expect(find(".clip-target").title).toBe("merged.mp4");
    expect(find(".order-card").dataset.clip).toBe("1");
    responses.set("refresh_folder", () => ({ root, clips: [], warnings: [] }));
    click("#refresh-folder");
    expect(document.querySelector(".gui-confirm[open]")).toBeNull();
    await vi.waitFor(() => expect(find("#library-empty").hidden).toBe(false));
  });

  it("does not prompt after a scan", async () => {
    responses.set("scan_caps", () => ({
      clips: [
        { id: 0, ranges: [] },
        { id: 1, ranges: [] },
      ],
    }));
    click("#scan-caps");
    await vi.waitFor(() => expect(find("#progress-label").textContent).toContain("検出しました"));
    expect(dialog("result").open).toBe(false);
    expect(invoke).not.toHaveBeenCalledWith("trash_export_sources");
  });

  it("does not prompt after export verification fails", async () => {
    responses.set("export_video", () => {
      throw new Error("出力の検証に失敗しました");
    });
    await beginSave();
    await vi.waitFor(() =>
      expect(find("#status").textContent).toContain("出力の検証に失敗しました"),
    );
    expect(dialog("result").open).toBe(false);
    expect(invoke).not.toHaveBeenCalledWith("refresh_after_export", expect.anything());
    expect(invoke).not.toHaveBeenCalledWith("trash_export_sources");
  });

  it("does not prompt after cancelling the export retry", async () => {
    responses.set("export_video", () => ({ retry }));
    await beginSave();
    await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
    click(".gui-confirm[open] [autofocus]");
    await vi.waitFor(() =>
      expect(find("#status").textContent).toContain("書き出しを取り消しました"),
    );
    expect(dialog("result").open).toBe(false);
    expect(invoke).not.toHaveBeenCalledWith("refresh_after_export", expect.anything());
    expect(invoke).not.toHaveBeenCalledWith("trash_export_sources");
  });
});
