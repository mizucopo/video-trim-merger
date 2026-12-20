// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { afterEach, expect, it, vi } from "vitest";

const invoke = vi.hoisted(() => vi.fn<(command: string) => Promise<unknown>>());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("shows the source folder guidance and updates the full path after each selection", async () => {
  const page = readFileSync("index.html", "utf8");
  document.body.innerHTML = new DOMParser().parseFromString(page, "text/html").body.innerHTML;
  const chooseFolder = document.querySelector<HTMLButtonElement>("#choose-folder");
  const guide = document.getElementById("folder-guide");
  const info = document.getElementById("folder-info");
  if (!chooseFolder || !guide || !info) throw new Error("Missing source folder controls");

  vi.stubGlobal(
    "IntersectionObserver",
    class {
      disconnect(): void {}
    },
  );
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
  vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => {});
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
  const openFolder = async (): Promise<void> => {
    chooseFolder.click();
    await vi.waitFor(() => expect(chooseFolder.disabled).toBe(false));
  };

  expect(guide.textContent?.trim()).toBe(
    "フォルダを選択するか、動画一覧に動画をドロップしてください（サブフォルダも検索）",
  );
  expect(guide.hidden).toBe(false);
  expect(info.hidden).toBe(true);
  await openFolder();
  expect(guide.hidden).toBe(false);
  expect(info.hidden).toBe(true);

  await openFolder();
  expect(guide.hidden).toBe(true);
  expect(info.hidden).toBe(false);
  expect(info.querySelector("strong")?.textContent).toBe(firstRoot);
  expect(info.querySelector("small")?.textContent).toBe("サブフォルダを含む");

  await openFolder();
  expect(info.querySelector("strong")?.textContent).toBe(nextRoot);
  await openFolder();
  expect(info.querySelector("strong")?.textContent).toBe(nextRoot);
  expect(invoke.mock.calls).toEqual([
    ["check_update", { legacySkip: null }],
    ["gpu_status"],
    ...Array.from({ length: 4 }, () => ["open_folder"]),
  ]);
});
