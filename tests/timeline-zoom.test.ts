// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { afterEach, expect, it, vi } from "vitest";

const invoke = vi.hoisted(() => vi.fn<(command: string, args?: unknown) => Promise<unknown>>());
vi.mock("@tauri-apps/api/core", () => ({
  invoke,
  convertFileSrc: () => "asset://preview",
}));

const duration = 7200;
const previewOffset = 0.3;
const viewport = 900;

function find<T extends HTMLElement>(selector: string): T {
  const node = document.querySelector<T>(selector);
  if (!node) throw new Error(`Missing ${selector}`);
  return node;
}

function setInput(selector: string, value: number, event: "change" | "input"): void {
  const input = find<HTMLInputElement>(selector);
  input.valueAsNumber = value;
  input.dispatchEvent(new Event(event, { bubbles: true }));
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("keeps viewing and editing independent on a long clip and previews each adjusted edge", async () => {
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
              name: "long.mp4",
              relativePath: "long.mp4",
              duration,
              previewOffset,
              width: 160,
              height: 90,
              captureDay: null,
              capturedAt: null,
            },
          ],
        };
      case "preview_path":
        return "/fixtures/long.mp4";
      case "apply_edits":
        return duration;
      default:
        throw new Error(`Unexpected command ${command}`);
    }
  });

  const scroller = find("#timeline-scroll");
  const track = find("#timeline-track");
  const timeline = find("#timeline");
  Object.defineProperty(scroller, "clientWidth", { value: viewport });
  timeline.setPointerCapture = vi.fn();
  vi.spyOn(timeline, "getBoundingClientRect").mockImplementation(
    () =>
      new DOMRect(
        40 - scroller.scrollLeft,
        0,
        (parseFloat(track.style.width) / 100) * viewport,
        77,
      ),
  );
  const xAt = (time: number): number => {
    const { left, width } = timeline.getBoundingClientRect();
    return left + (time / duration) * width;
  };
  const drag = (edge: "start" | "end", from: number, to: number): (() => void) => {
    const pointer = { pointerId: 1, bubbles: true, button: 0 };
    // Grab away from the mathematical edge, as a user can within its handle.
    const grab = edge === "start" ? -3 : 3;
    find(`.handle.${edge}`).dispatchEvent(
      new PointerEvent("pointerdown", { ...pointer, clientX: xAt(from) + grab }),
    );
    timeline.dispatchEvent(
      new PointerEvent("pointermove", { ...pointer, clientX: xAt(to) + grab }),
    );
    return () => timeline.dispatchEvent(new PointerEvent("pointerup", pointer));
  };

  await import("../src/main");
  find("#choose-folder").click();
  await vi.waitFor(() => expect(find<HTMLInputElement>(".clip-row input").disabled).toBe(false));
  find<HTMLInputElement>(".clip-row input").click();
  const video = find<HTMLVideoElement>("#player");
  video.dispatchEvent(new Event("loadedmetadata"));
  const expectPreview = (time: number, label: string): void => {
    expect(video.currentTime).toBeCloseTo(time + previewOffset, 6);
    expect(find<HTMLOutputElement>("#position").value).toBe(label);
  };
  const expectEdges = (start: number, end: number): void => {
    expect(find<HTMLInputElement>("#range-start").valueAsNumber).toBe(start);
    expect(find<HTMLInputElement>("#range-end").valueAsNumber).toBe(end);
  };

  setInput("#seek", 6200, "input");
  find("#add-range").click();
  setInput("#range-start", 6200.2, "change");
  setInput("#range-end", 6200.59, "change");
  find("#apply-edits").click();
  const exportButton = find<HTMLButtonElement>("#export");
  await vi.waitFor(() => expect(exportButton.disabled).toBe(false));
  expect(find("#apply-state").textContent).toBe("除外適用済み · 02:00:00.00");
  expect(find("#ruler").textContent).toContain("00:50:00");

  setInput("#timeline-zoom", 100, "input");
  expect(xAt(6200.59)).toBeCloseTo(40 + viewport / 2);
  expect(find("#ruler").textContent).toContain("01:43:20.50");
  const centered = scroller.scrollLeft;
  scroller.scrollLeft += viewport * 4;
  scroller.dispatchEvent(new Event("scroll"));
  expect(find("#ruler").textContent).toContain("01:43:32.50");
  expectPreview(6200.59, "01:43:20.59");
  expectEdges(6200.2, 6200.59);
  expect(exportButton.disabled).toBe(false);
  scroller.scrollLeft = centered;
  scroller.dispatchEvent(new Event("scroll"));

  const finishStart = drag("start", 6200.2, 6200.27);
  expectPreview(6200.27, "01:43:20.27");
  expectEdges(6200.27, 6200.59);
  finishStart();
  const finishEnd = drag("end", 6200.59, 6200.47);
  expectPreview(6200.47, "01:43:20.47");
  expectEdges(6200.27, 6200.47);
  finishEnd();
  expect(exportButton.disabled).toBe(false);
  exportButton.click();
  expect(find("#status").textContent).toContain("除外区間に未適用の変更があります。");
  expect(invoke.mock.calls.some(([command]) => command === "prepare_export")).toBe(false);

  find("#timeline-fit").click();
  expect(find<HTMLInputElement>("#timeline-zoom").valueAsNumber).toBe(0);
  expect(track.style.width).toBe("100%");
  expect(scroller.scrollLeft).toBe(0);
  expectPreview(6200.47, "01:43:20.47");
  expectEdges(6200.27, 6200.47);
  find("#apply-edits").click();
  await vi.waitFor(() => expect(find("#apply-state").textContent).toContain("除外適用済み"));
  expect(invoke).toHaveBeenLastCalledWith("apply_edits", {
    clips: [{ id: 0, exclusions: [{ start: 6200.27, end: 6200.47, kind: "manual" }] }],
  });
});
