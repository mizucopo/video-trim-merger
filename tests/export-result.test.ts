// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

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
const result = {
  path: `${root}/merged.mp4`,
  record: "{}",
  sources: ["first.mp4", "subfolder/second.mp4"],
  postExportActions: true,
};
const retry = { reason: "再エンコードが必要です。", changes: [] };
const responses = new Map<string, () => unknown>();
const untrimmedClips = [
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

function dialog(id: string): HTMLDialogElement {
  return find<HTMLDialogElement>(`#${id}-dialog`);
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

beforeEach(async () => {
  vi.resetModules();
  invoke.mockReset();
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
  responses.set("open_folder", () => ({ root, name: "fixtures", clips, warnings: [] }));
  responses.set("preview_path", () => `${root}/first.mp4`);
  responses.set("apply_edits", () => 4);
  responses.set("prepare_export", () => ({ reencode: null }));
  responses.set("export_video", () => result);
  responses.set("open_exported_video", () => undefined);
  responses.set("dismiss_export_result", () => undefined);
  invoke.mockImplementation(async (command) => {
    const response = responses.get(command);
    if (!response) throw new Error(`Unexpected command ${command}`);
    return response();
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
    expect(invoke).toHaveBeenCalledWith("prepare_export", {
      clips: [{ id: 0, exclusions: [{ start: 0, end: 1, kind: "cap" }] }],
    });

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
    expect(invoke).toHaveBeenCalledWith("prepare_export", {
      clips: [{ id: 0, exclusions: [{ start: 0, end: 1, kind: "manual" }] }],
    });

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
      invoke.mock.calls.filter(([command]) => !["open_folder", "preview_path"].includes(command)),
    ).toEqual([
      ["prepare_export", { clips: [...untrimmedClips].reverse() }],
      ["export_video", { partial: false, reencode: false, progress: expect.anything() }],
    ]);
    expect(find("#result-path").textContent).toBe(result.path);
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

    const clips = [
      { id: 0, exclusions: [{ start: 0, end: 1, kind: "manual" }] },
      untrimmedClips[1],
    ];
    expect(invoke).toHaveBeenCalledWith("apply_edits", { clips });
    expect(invoke).toHaveBeenCalledWith("prepare_export", { clips });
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
    expect(invoke).toHaveBeenCalledWith("prepare_export", { clips: untrimmedClips });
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

    expect(invoke).toHaveBeenCalledWith("prepare_export", { clips: untrimmedClips });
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
