// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { afterEach, expect, it, vi } from "vitest";

const invoke = vi.hoisted(() => vi.fn<(command: string) => Promise<unknown>>());
const startUpdater = vi.hoisted(() => vi.fn<(busy: () => boolean) => () => void>());
vi.mock("@tauri-apps/api/core", () => ({ invoke, convertFileSrc: () => "asset://preview" }));
vi.mock("../src/lib/updater", () => ({ startUpdater }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("pauses update prompts during folder loading and while a clip is selected for editing", async () => {
  const page = readFileSync("index.html", "utf8");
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

  const refresh = vi.fn<(busy: boolean) => void>();
  startUpdater.mockImplementation((isBusy) => () => refresh(isBusy()));
  invoke.mockImplementation(async (command) => {
    switch (command) {
      case "gpu_status":
        return { available: false, message: "未対応です。" };
      case "open_folder":
        return {
          root: "/fixtures",
          name: "fixtures",
          warnings: [],
          clips: [
            {
              id: 0,
              name: "clip.mp4",
              relativePath: "clip.mp4",
              duration: 20,
              previewOffset: 0,
              width: 160,
              height: 90,
              captureDay: null,
              capturedAt: null,
            },
          ],
        };
      case "preview_path":
        return "/fixtures/clip.mp4";
      default:
        throw new Error(`Unexpected command ${command}`);
    }
  });

  await import("../src/main");
  expect(refresh).toHaveBeenLastCalledWith(false);
  document.getElementById("choose-folder")?.click();
  expect(refresh).toHaveBeenLastCalledWith(true);
  await vi.waitFor(() => expect(refresh).toHaveBeenLastCalledWith(false));
  const checkbox = document.querySelector<HTMLInputElement>('#clips input[type="checkbox"]');
  if (!checkbox) throw new Error("Missing clip");
  checkbox.click();
  expect(refresh).toHaveBeenLastCalledWith(true);
  checkbox.click();
  expect(refresh).toHaveBeenLastCalledWith(false);
});
