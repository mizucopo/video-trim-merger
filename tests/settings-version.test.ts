// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { clearMocks, mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mockDialogs } from "./dialogs";

const page = readFileSync("index.html", "utf8");
const offer = { rid: 42, currentVersion: "1.2.3", version: "1.3.0", skipped: false };
const check = vi.fn<() => Promise<typeof offer | null>>();
const download = vi.fn<(args: unknown) => string>(() => "/tmp/update.zip");

beforeEach(() => {
  vi.resetModules();
  vi.clearAllMocks();
  document.body.innerHTML = new DOMParser().parseFromString(page, "text/html").body.innerHTML;
  vi.stubGlobal("IntersectionObserver", class {});
  mockDialogs();
  mockWindows("main");
});

async function start(version: string | null = offer.currentVersion) {
  mockIPC(
    (command, args) => {
      if (command === "plugin:app|version") {
        if (!version) throw new Error("Version unavailable");
        return version;
      }
      if (command === "gpu_status") return { available: false, message: "未対応です。" };
      if (command === "check_update") return check();
      if (command === "download_update") return download(args);
      if (command === "plugin:resources|close") return;
      throw new Error(`Unexpected command: ${command}`);
    },
    { shouldMockEvents: true },
  );
  await import("../src/main");
}

function openSettings() {
  document.querySelector<HTMLButtonElement>('button[aria-label="設定"]')!.click();
  return document.querySelector<HTMLButtonElement>(".gui-settings-body > :last-child > button")!;
}

afterEach(() => {
  window.dispatchEvent(new Event("pagehide"));
  clearMocks();
  vi.unstubAllGlobals();
});

it.each(["1.2.3", "1.3.0-rc.1"])(
  "shows the running build %s in settings offline",
  async (version) => {
    check.mockRejectedValue(new Error("Offline"));
    await start(version);
    const button = openSettings();
    expect(button.textContent).toBe(`v${version}`);
    expect(button.getAttribute("aria-label")).toBe(`新しいバージョンを確認 (v${version})`);
    button.click();
    await vi.waitFor(() =>
      expect(document.querySelector(".gui-notice[open]")?.textContent).toContain(
        "バージョンを確認できませんでした",
      ),
    );
  },
);

it("keeps startup checks when the running version is unavailable", async () => {
  check.mockResolvedValue(offer);
  await start(null);
  await vi.waitFor(() => expect(document.querySelector("#app-update-dialog[open]")).toBeTruthy());
  expect(document.querySelector(".gui-version button")).toBeNull();
});

async function deferStartupInSettings() {
  let resolveStartup!: (result: typeof offer) => void;
  check.mockReturnValue(
    new Promise((resolve) => {
      resolveStartup = resolve;
    }),
  );
  await start();
  const button = openSettings();
  resolveStartup(offer);
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(document.querySelector("#app-update-dialog[open]")).toBeNull();
  return button;
}

it("resumes a deferred startup offer when settings close", async () => {
  await deferStartupInSettings();
  document.querySelector<HTMLButtonElement>('button[aria-label="設定を閉じる"]')!.click();
  await vi.waitFor(() => expect(document.querySelector("#app-update-dialog[open]")).toBeTruthy());
  expect(check).toHaveBeenCalledOnce();
});

it("opens a deferred startup offer on request and returns to settings on Esc", async () => {
  const button = await deferStartupInSettings();
  button.click();
  const dialog = document.querySelector<HTMLDialogElement>("#app-update-dialog[open]")!;
  expect(check).toHaveBeenCalledOnce();
  expect(document.activeElement?.textContent).toBe("あとで");
  dialog.dispatchEvent(
    new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }),
  );
  expect(dialog.isConnected).toBe(false);
  expect(document.querySelector(".gui-settings[open]")).toBeTruthy();
  expect(document.activeElement).toBe(button);
  expect(download).not.toHaveBeenCalled();
});

it("downloads a skipped release from settings only after explicit confirmation", async () => {
  check.mockResolvedValue({ ...offer, skipped: true });
  await start();
  expect(document.querySelector("#app-update-dialog[open]")).toBeNull();
  openSettings().click();
  await vi.waitFor(() => expect(document.querySelector("#app-update-dialog[open]")).toBeTruthy());
  expect(check).toHaveBeenCalledTimes(2);
  expect(download).not.toHaveBeenCalled();
  document.querySelector<HTMLButtonElement>(".app-update-primary")!.click();
  expect(download).toHaveBeenCalledWith({ rid: offer.rid });
  await vi.waitFor(() =>
    expect(document.querySelector("#app-update-dialog")?.textContent).toContain("/tmp/update.zip"),
  );
});
