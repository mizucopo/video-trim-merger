// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, expect, it, vi } from "vitest";
import { mockDialogs } from "./dialogs";

mockDialogs();

const page = readFileSync("index.html", "utf8");

afterEach(() => {
  window.dispatchEvent(new Event("pagehide"));
  clearMocks();
  vi.unstubAllGlobals();
});

it.each(["1.2.3", "1.3.0-rc.1"])(
  "shows the running build %s in settings offline",
  async (version) => {
    vi.resetModules();
    document.body.innerHTML = new DOMParser().parseFromString(page, "text/html").body.innerHTML;
    vi.stubGlobal("IntersectionObserver", class {});
    mockIPC((command) => {
      if (command === "plugin:app|version") return version;
      if (command === "gpu_status") return { available: false, message: "未対応です。" };
      throw new Error("Offline");
    });

    await import("../src/main");
    const footer = document.querySelector(".gui-settings-body > :last-child");
    const action = footer?.querySelector<HTMLButtonElement>("button");
    expect(action?.textContent).toBe(`v${version}`);
    expect(footer?.querySelector(".gui-tip")?.textContent).toBe("新しいバージョンを確認");
    await vi.waitFor(() => expect(document.querySelector(".gui-notice")).toBeNull());
    const settings = document.querySelector<HTMLDialogElement>(".gui-settings")!;
    settings.showModal();
    action?.click();
    await vi.waitFor(() =>
      expect(document.querySelector(".gui-notice")?.textContent).toContain(
        "バージョンを確認できませんでした",
      ),
    );
    const notice = document.querySelector<HTMLDialogElement>(".gui-notice")!;
    notice.querySelector<HTMLButtonElement>("button")?.click();
    await vi.waitFor(() => expect(notice.isConnected).toBe(false));
    expect(settings.open).toBe(true);
  },
);
