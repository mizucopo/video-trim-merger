// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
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
const retry = { reason: "再エンコードが必要です。", changes: [] };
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

function toggleGpu(): void {
  click("#open-settings");
  expect(dialog("settings").open).toBe(true);
  click("#settings-use-gpu");
  click("#close-settings");
}

function dialog(id: string): HTMLDialogElement {
  return find<HTMLDialogElement>(`#${id}-dialog`);
}

function expectPreparation(clips: ClipEdits[] = untrimmedClips, gpuMode = "enabled"): void {
  expect(invoke).toHaveBeenCalledWith("prepare_export", {
    clips,
    gpuMode,
    operationId: expect.any(String),
    progress: expect.anything(),
  });
}

async function beginSave(): Promise<void> {
  click("#apply-edits");
  await vi.waitFor(() => expect(find("#apply-state").textContent).toContain("除外適用済み"));
  click("#export");
}

async function saveSuccessfully(): Promise<void> {
  await beginSave();
  await vi.waitFor(() => expect(dialog("result").open).toBe(true));
}

async function expectKept(): Promise<void> {
  await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith("dismiss_export_result"));
  expect(dialog("result").open).toBe(false);
  expect(invoke).not.toHaveBeenCalledWith("trash_export_sources");
}

function mountPage(): void {
  document.body.innerHTML = new DOMParser().parseFromString(page, "text/html").body.innerHTML;
  for (const modal of document.querySelectorAll("dialog")) {
    modal.showModal = () => {
      modal.open = true;
    };
    modal.close = (returnValue = "") => {
      if (!modal.open) return;
      modal.returnValue = returnValue;
      modal.open = false;
      modal.dispatchEvent(new Event("close"));
    };
  }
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
  const clips = [...result.sources, "unselected.mp4"].map((relativePath, id) => ({
    id,
    name: relativePath.split("/").at(-1),
    relativePath,
    duration: 2,
    width: 160,
    height: 90,
    captureDay: null,
    capturedAt: null,
  }));
  responses.clear();
  responses.set("check_update", () => null);
  responses.set("gpu_status", () => gpuAvailable);
  responses.set("open_folder", () => ({ root, name: "fixtures", clips, warnings: [] }));
  responses.set("preview_path", () => `${root}/first.mp4`);
  responses.set("apply_edits", () => 4);
  responses.set("prepare_export", () => ({ reencode: null }));
  responses.set("export_video", () => result);
  responses.set("open_exported_video", () => undefined);
  responses.set("dismiss_export_result", () => undefined);
  invoke.mockImplementation(async (command, args) => {
    const response = responses.get(command);
    if (!response) throw new Error(`Unexpected command ${command}`);
    return response(args);
  });
  await import("../src/main");
  click("#choose-folder");
  await vi.waitFor(() => expect(find<HTMLButtonElement>("#choose-folder").disabled).toBe(false));
  for (const checkbox of [...document.querySelectorAll<HTMLInputElement>(".clip-row input")].slice(
    0,
    2,
  )) {
    checkbox.click();
  }
});

afterEach(() => {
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
    const scan = async (): Promise<void> => {
      const button = find<HTMLButtonElement>("#scan-caps");
      expect(button.disabled).toBe(false);
      button.click();
      await vi.waitFor(() => expect(button.disabled).toBe(false));
    };
    await scan();
    expect(find("#progress-label").textContent).toBe("0件のキャップ候補を検出しました。");
    expectSingleSaveBlocked();

    ranges = [{ start: 0, end: 1 }];
    await scan();
    expect(find("#export-hint").hidden).toBe(true);
    expectApplyGuidance();

    responses.set("apply_edits", () => 1);
    responses.set("prepare_export", () => null);
    await beginSave();
    await vi.waitFor(() => expect(find("#status").textContent).toBe("書き出しを取り消しました。"));
    expectPreparation([{ id: 0, exclusions: [{ start: 0, end: 1, kind: "cap" }] }]);

    ranges = [];
    await scan();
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
          operationId: expect.any(String),
          progress: expect.anything(),
        },
      ],
      [
        "export_video",
        {
          partial: false,
          reencode: false,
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
    const scan = async (): Promise<void> => {
      click("#scan-caps");
      await vi.waitFor(() => expect(find<HTMLButtonElement>("#scan-caps").disabled).toBe(false));
    };

    await scan();
    expectApplyGuidance();
    click("#apply-edits");
    await vi.waitFor(() => expect(find("#apply-state").textContent).toContain("除外適用済み"));
    await scan();
    expect(find("#apply-state").textContent).toContain("除外適用済み");

    ranges = [];
    await scan();
    expectApplyGuidance();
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
  expect(find("#export-hint").hidden).toBe(false);
  expect(find("#export-hint").textContent).toBe("結合する動画にチェックを入れてください。");
});

describe("GPU assistance", () => {
  function expectOption(checked: boolean, disabled: boolean): void {
    const checkbox = find<HTMLInputElement>("#settings-use-gpu");
    expect(checkbox.checked).toBe(checked);
    expect(checkbox.disabled).toBe(disabled);
  }

  async function restart(): Promise<void> {
    vi.resetModules();
    mountPage();
    await import("../src/main");
  }

  const preference = "video-trim-merger.useGpu";
  const unavailable = { available: false, message: "対応するエンコーダーがありません。" };

  it("uses the probe as the default without persisting an automatic choice", async () => {
    expect(find(".app-footer").textContent).not.toContain("GPU支援");
    expectOption(true, false);
    expect(find("#gpu-status").textContent).toContain("初期オン");
    expect(find("#gpu-status").textContent).toContain(gpuAvailable.message);
    responses.set("gpu_status", () => unavailable);
    await restart();
    expectOption(false, true);
    expect(find("#gpu-status").textContent).toContain("初期オフ");
    expect(find("#gpu-status").textContent).toContain(unavailable.message);
    expect(window.localStorage.getItem(preference)).toBeNull();
    responses.set("gpu_status", () => gpuAvailable);
    await restart();
    expectOption(true, false);
  });

  it("keeps a legacy off through rechecks until explicitly reset to a fresh probe", async () => {
    window.localStorage.setItem(preference, "false");
    await restart();
    expectOption(false, false);
    click("#open-settings");
    click("#recheck-gpu");
    await vi.waitFor(() => expectOption(false, false));
    expect(window.localStorage.getItem(preference)).toBe("false");
    responses.set("gpu_status", () => unavailable);
    click("#reset-gpu");
    expectOption(false, true);
    await vi.waitFor(() => expect(find("#gpu-status").textContent).toContain(unavailable.message));
    expect(window.localStorage.getItem(preference)).toBeNull();
    responses.set("gpu_status", () => gpuAvailable);
    click("#recheck-gpu");
    await vi.waitFor(() => expectOption(true, false));
    await restart();
    expectOption(true, false);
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
    expect(find("#gpu-status").textContent).toContain("CPU");
    expect(window.localStorage.getItem(preference)).toBe("true");
    responses.set("gpu_status", () => gpuAvailable);
    await restart();
    expectOption(true, false);
  });

  it("falls back on a failed probe and restores the saved choice on recheck", async () => {
    toggleGpu();
    toggleGpu();
    click("#open-settings");
    responses.set("gpu_status", () => Promise.reject("FFmpeg が見つかりません。"));
    click("#recheck-gpu");
    await vi.waitFor(() => expect(find("#gpu-status").textContent).toContain("FFmpeg"));
    click("#close-settings");
    await saveSuccessfully();
    expectPreparation(untrimmedClips, "unavailable");
    click("#keep-sources");
    await expectKept();
    expectOption(true, true);
    expect(window.localStorage.getItem(preference)).toBe("true");
    click("#open-settings");
    responses.set("gpu_status", () => gpuAvailable);
    click("#recheck-gpu");
    await vi.waitFor(() => expectOption(true, false));
    expect(find("#gpu-status").textContent).toContain(gpuAvailable.message);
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
      click("#open-settings");
      click("#recheck-gpu");
      expectOption(choice === "manual", true);
      expect(find<HTMLButtonElement>("#recheck-gpu").disabled).toBe(true);
      expect(find<HTMLButtonElement>("#reset-gpu").disabled).toBe(true);
      click("#close-settings");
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
      dialog("confirm").close("cancel");
      await vi.waitFor(() => expect(find<HTMLButtonElement>("#export").disabled).toBe(false));
      expectOption(true, false);
      expect(find("#gpu-status").textContent).toContain(gpuUnavailable);
      expect(window.localStorage.getItem(preference)).toBeNull();
      invoke.mockClear();
      click("#export");
      expectPreparation();
      await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
      dialog("confirm").close("cancel");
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
    expect(find<HTMLButtonElement>("#open-settings").disabled).toBe(true);
    await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
    expect(invoke).not.toHaveBeenCalledWith("export_video", expect.anything());
    dialog("confirm").close("confirm");
    await vi.waitFor(() => expect(dialog("result").open).toBe(true));
    expect(find("#result-video-processing").textContent).toBe(videoProcessing);
    click("#keep-sources");
    await expectKept();
    expectOption(true, false);
    expect(window.localStorage.getItem(preference)).toBe("true");
    expect(find("#gpu-status").textContent).toContain("GPUの初期化に失敗しました。");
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
    const confirm = vi.spyOn(dialog("confirm"), "showModal");

    await saveSuccessfully();

    expect(confirm).not.toHaveBeenCalled();
    expect(invoke).toHaveBeenCalledWith("export_video", {
      partial: false,
      reencode: false,
      operationId: expect.any(String),
      progress: expect.anything(),
    });
  });
});

describe("partial conversion approval", () => {
  it.each(["confirm", "cancel"])(
    "waits for a separate fallback decision (%s)",
    async (decision) => {
      const partial = {
        kind: "partial",
        reason: "映像の形式を揃える必要があります。",
        changes: ["second.mp4 の映像を再エンコードします。"],
      };
      const fallback = {
        kind: "full",
        reason: "部分再エンコード後のつなぎ目を検証できませんでした。",
        changes: ["両方の素材を再エンコードします。"],
      };
      const exportCalls = () => invoke.mock.calls.filter(([command]) => command === "export_video");
      responses.set("prepare_export", () => ({
        reencode: partial,
      }));
      responses.set("export_video", () =>
        exportCalls().length === 1 ? { retry: fallback } : result,
      );

      await beginSave();
      await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
      expect(find("#confirm-heading").textContent).toBe("部分再エンコードの確認");
      expect(find("#confirm-message").textContent).toBe(partial.reason);
      expect(find("#confirm-changes li").textContent).toBe(partial.changes[0]);
      expect(exportCalls()).toHaveLength(0);

      dialog("confirm").close("confirm");
      await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
      expect(find("#confirm-heading").textContent).toBe("追加の再エンコードの確認");
      expect(find("#confirm-message").textContent).toBe(fallback.reason);
      expect(find("#confirm-changes li").textContent).toBe(fallback.changes[0]);
      expect(exportCalls()).toEqual([
        ["export_video", expect.objectContaining({ partial: true, reencode: false })],
      ]);

      dialog("confirm").close(decision);
      if (decision === "cancel") {
        await vi.waitFor(() =>
          expect(find("#status").textContent).toBe("書き出しを取り消しました。"),
        );
        expect(exportCalls()).toHaveLength(1);
        expect(dialog("result").open).toBe(false);
      } else {
        await vi.waitFor(() => expect(dialog("result").open).toBe(true));
        expect(exportCalls()).toHaveLength(2);
        expect(exportCalls().at(-1)).toEqual([
          "export_video",
          expect.objectContaining({ partial: false, reencode: true }),
        ]);
        click("#keep-sources");
        await expectKept();
      }
    },
  );
});

describe("cancelling a running operation", () => {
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
    index: 1,
    count: 2,
    name: "first.mp4",
    processed: 0.5,
    duration: 2,
    scanned: 0.5,
    total: 4,
  };
  const emptyScan = { clips: [{ id: 0, ranges: [] }] };

  it("preserves the GPU choice when the CPU fallback is cancelled", async () => {
    const pending = suspend("export_video");
    responses.set("prepare_export", () => ({ reencode: retry }));
    responses.set("cancel_operation", () => "cancelling");
    click("#export");
    await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
    dialog("confirm").close("confirm");
    await vi.waitFor(() => expect(pending.operationId).toEqual(expect.any(String)));
    pending.progress({ stage: "gpu_unavailable", reason: "GPUエラー" });
    expect(find("#progress-detail").textContent).toBe("GPUエラー");
    pending.progress({ stage: "encode", processed: 1, duration: 4 });
    expect(find("#progress-label").textContent).toBe("CPUで再処理中");
    escape();
    click("#cancel-operation");
    pending.fail("operation_cancelled");
    await vi.waitFor(() => expect(find("#status").textContent).toBe("中止しました。"));
    expect(find<HTMLInputElement>("#settings-use-gpu").disabled).toBe(false);
    expect(find<HTMLInputElement>("#settings-use-gpu").checked).toBe(true);
  });

  it("opens a safely focused confirmation and continues scanning on Esc, close, or Continue", async () => {
    const scan = suspend("scan_caps");
    const modal = dialog("cancel-operation");

    expect(escape()).toBe(true);
    click("#scan-caps");
    expect(escape()).toBe(true);
    scan.progress(scanProgress);
    expect(escape()).toBe(false);
    expect(modal.open).toBe(true);
    expect(find("#cancel-operation-name").textContent).toBe("レンズキャップ区間のスキャン");
    expect(document.activeElement).toBe(find("#continue-operation"));
    expect(escape(true)).toBe(false);
    expect(modal.open).toBe(true);

    expect(escape()).toBe(false);
    expect(modal.open).toBe(false);
    expect(escape(true)).toBe(false);
    expect(modal.open).toBe(false);
    escape();
    modal.close();
    escape();
    click("#continue-operation");
    expect(modal.open).toBe(false);
    expect(invoke).not.toHaveBeenCalledWith("cancel_operation", expect.anything());

    scan.finish(emptyScan);
    await vi.waitFor(() => expect(find("#progress-label").textContent).toContain("検出しました"));
    expect(escape()).toBe(true);
  });

  it("waits for scan cleanup, keeps the applied exclusions, and allows a fresh scan", async () => {
    responses.set("scan_caps", () => ({ clips: [{ id: 0, ranges: [{ start: 0, end: 1 }] }] }));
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
    click("#cancel-operation");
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
    expect(escape()).toBe(true);
    expect(dialog("cancel-operation").open).toBe(false);

    preparation.progress({ stage: "preparing" });
    expect(escape()).toBe(false);
    expect(find("#cancel-operation-name").textContent).toBe("書き出しの準備");
    click("#cancel-operation");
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
          expect(escape()).toBe(true);
          expect(dialog("cancel-operation").open).toBe(false);
          dialog("confirm").close("confirm");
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
      expect(find("#cancel-operation-name").textContent).toBe(name);
      click("#continue-operation");
      expect(dialog("cancel-operation").open).toBe(false);
      expect(invoke).not.toHaveBeenCalledWith("cancel_operation", expect.anything());

      escape();
      click("#cancel-operation");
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
        exportRun.progress({ stage: "save" });
        click("#cancel-operation");
        expect(invoke).not.toHaveBeenCalledWith("cancel_operation", expect.anything());
      } else {
        click("#cancel-operation");
        expect(invoke).toHaveBeenCalledWith("cancel_operation", {
          operationId: exportRun.operationId,
        });
      }
      await vi.waitFor(() => expect(find("#status").textContent).toBe("出力を確定中…"));
      expect(escape()).toBe(true);
      expect(dialog("cancel-operation").open).toBe(false);

      exportRun.finish(result);
      await vi.waitFor(() => expect(dialog("result").open).toBe(true));
      expect(find("#status").hidden).toBe(true);
      expect(find("#progress-label").textContent).toBe("書き出しました。");
      click("#keep-sources");
      await expectKept();
    },
  );

  it("closes the confirmation if the task finishes while it is open", async () => {
    const scan = suspend("scan_caps");
    click("#scan-caps");
    scan.progress(scanProgress);
    escape();
    expect(dialog("cancel-operation").open).toBe(true);
    scan.finish(emptyScan);
    await vi.waitFor(() => expect(dialog("cancel-operation").open).toBe(false));
    expect(find("#progress-label").textContent).toBe("0件のキャップ候補を検出しました。");

    const next = suspend("scan_caps");
    click("#scan-caps");
    next.progress(scanProgress);
    click("#cancel-operation");
    expect(invoke).not.toHaveBeenCalledWith("cancel_operation", expect.anything());
    next.finish(emptyScan);
    await vi.waitFor(() => expect(find<HTMLButtonElement>("#scan-caps").disabled).toBe(false));
  });
});

describe("export cleanup confirmation", () => {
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
    expect(find("#keep-sources").textContent).toBe("閉じる");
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
    await saveSuccessfully();
    expect(invoke).not.toHaveBeenCalledWith("trash_export_sources");
    click("#trash-sources");
    await vi.waitFor(() => expect(dialog("result").open).toBe(false));
    expect(invoke.mock.calls.filter(([command]) => command === "trash_export_sources")).toEqual([
      ["trash_export_sources"],
    ]);
    expect(find("#status").textContent).toContain("2件");
    expect(
      [...document.querySelectorAll<HTMLButtonElement>(".clip-target")].map((row) => row.title),
    ).toEqual(["unselected.mp4"]);
  });

  it("shows the remaining file and reason when only some moves succeed", async () => {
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
    click("#keep-sources");
    expect(dialog("result").open).toBe(false);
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
    expect(invoke).not.toHaveBeenCalledWith("trash_export_sources");
  });

  it("does not prompt after cancelling the export retry", async () => {
    responses.set("export_video", () => ({ retry }));
    await beginSave();
    await vi.waitFor(() => expect(dialog("confirm").open).toBe(true));
    dialog("confirm").close("cancel");
    await vi.waitFor(() =>
      expect(find("#status").textContent).toContain("書き出しを取り消しました"),
    );
    expect(dialog("result").open).toBe(false);
    expect(invoke).not.toHaveBeenCalledWith("trash_export_sources");
  });
});
