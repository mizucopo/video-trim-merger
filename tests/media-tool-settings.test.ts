// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mountMediaToolSettings } from "../src/lib/media-tool-settings";

const page = readFileSync("index.html", "utf8");
const paths = { ffmpeg: "C:\\Video Tools\\ffmpeg.exe", ffprobe: "" };
const ipc = vi.fn<Parameters<typeof mockIPC>[0]>();
const onChange = vi.fn();
const onApply = vi.fn();
const onGpu = vi.fn();
const row = (tool: keyof typeof paths) => ({
  input: document.querySelector<HTMLInputElement>(`#${tool}-path`)!,
  browse: document.querySelector<HTMLButtonElement>(`#browse-${tool}`)!,
  check: document.querySelector<HTMLButtonElement>(`#check-${tool}-path`)!,
  result: document.getElementById(`${tool}-path-result`)!,
});

beforeEach(() => {
  vi.resetAllMocks();
  document.body.innerHTML = new DOMParser().parseFromString(page, "text/html").body.innerHTML;
  document.getElementById("settings")!.hidden = false;
  mockIPC(ipc);
});
afterEach(clearMocks);

it("keeps restored paths and keyboard focus when browsing is cancelled, then applies a selection and clearing", async () => {
  const settings = mountMediaToolSettings({ paths, onChange, onApply, onGpu });
  const { input, browse, check, result } = row("ffmpeg");
  expect(input.value).toBe(paths.ffmpeg);
  expect(input.labels?.[0]?.textContent).toBe("ffmpeg のパス");
  expect(check.getAttribute("aria-label")).toBe("ffmpeg の疎通テスト");
  expect(result.hidden).toBe(true);
  expect(ipc).not.toHaveBeenCalled();
  const selected = "/Video Tools/ffmpeg";
  ipc.mockReturnValueOnce(null).mockReturnValueOnce(selected);
  browse.focus();
  browse.click();
  browse.blur();
  await vi.waitFor(() => expect(document.activeElement).toBe(browse));
  expect(ipc).toHaveBeenCalledWith("choose_tool", { tool: "ffmpeg" });
  expect(input.value).toBe(paths.ffmpeg);
  expect(onChange).not.toHaveBeenCalled();
  expect(onApply).not.toHaveBeenCalled();
  browse.click();
  await vi.waitFor(() => expect(onChange).toHaveBeenCalledWith({ ...paths, ffmpeg: selected }));
  expect(input.value).toBe(selected);
  expect(onApply).toHaveBeenCalledOnce();
  input.value = "";
  input.dispatchEvent(new Event("input"));
  expect(onChange).toHaveBeenLastCalledWith({ ffmpeg: "", ffprobe: "" });
  settings.setDisabled(true);
  expect([input, browse, check].every((control) => control.disabled)).toBe(true);
  settings.setDisabled(false);
  expect([input, browse, check].some((control) => control.disabled)).toBe(false);
});

it("tests a blank path using both settings and keeps a version mismatch distinct from failure", async () => {
  mountMediaToolSettings({ paths, onChange, onApply, onGpu });
  const { check, result } = row("ffprobe");
  const message = "✓ 正常（ffprobe 8.1）";
  const warning = "FFmpeg と ffprobe のバージョンが異なります。";
  ipc.mockReturnValue({ message, warning, gpu: null });
  check.focus();
  check.click();
  check.click();
  expect(result.textContent).toBe("確認中…");
  await vi.waitFor(() => expect(result.dataset.state).toBe("verified"));
  expect(ipc).toHaveBeenCalledExactlyOnceWith("check_tool", { tool: "ffprobe", paths });
  expect(result.textContent).toContain(message);
  expect(result.querySelector(".media-tool-warning")?.textContent).toBe(warning);
  expect(document.activeElement).toBe(check);
  expect(onGpu).not.toHaveBeenCalled();
  const input = row("ffmpeg").input;
  input.value = "";
  input.dispatchEvent(new Event("input"));
  expect(result.hidden).toBe(true);
  expect(result.textContent).toBe("");
});

it("reports GPU unavailability separately from a failed FFmpeg launch", async () => {
  mountMediaToolSettings({ paths, onChange, onApply, onGpu });
  const { check, result } = row("ffmpeg");
  const gpu = { available: false, message: "NVENC を利用できません。" };
  const message = "✓ 正常（FFmpeg 9.1）";
  const failure = "ffmpeg を起動できません。";
  ipc.mockReturnValueOnce({ message, warning: gpu.message, gpu }).mockRejectedValueOnce(failure);
  check.click();
  expect(onGpu).toHaveBeenCalledWith(null);
  await vi.waitFor(() => expect(onGpu).toHaveBeenLastCalledWith(gpu));
  expect(result.textContent).toContain(message);
  expect(result.dataset.state).toBe("verified");
  expect(result.querySelector(".media-tool-warning")?.textContent).toBe(gpu.message);
  check.click();
  await vi.waitFor(() => expect(result.textContent).toBe(failure));
  expect(result.dataset.state).toBe("failed");
  expect(onGpu).toHaveBeenLastCalledWith({ available: false, message: failure });
});

it("ignores late results when either path is edited and then restored", async () => {
  mountMediaToolSettings({ paths, onChange, onApply, onGpu });
  let finish!: (value: unknown) => void;
  const old = new Promise((resolve) => {
    finish = resolve;
  });
  const gpu = { available: true, message: "NVENC" };
  const message = "✓ 正常（FFmpeg 9.1 / NVENC 利用可能）";
  ipc.mockReturnValueOnce(old).mockReturnValueOnce({ message, gpu, warning: null });
  const { check, result } = row("ffmpeg");
  check.click();
  const { input } = row("ffprobe");
  for (const path of ["/a/ffprobe", ""]) {
    input.value = path;
    input.dispatchEvent(new Event("input"));
  }
  expect(result.hidden).toBe(true);
  check.click();
  await vi.waitFor(() => expect(result.textContent).toBe(message));
  finish({ message: "古い結果", gpu: { available: false, message: "失敗" }, warning: null });
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(result.textContent).toBe(message);
  expect(onGpu).toHaveBeenLastCalledWith(gpu);
});
