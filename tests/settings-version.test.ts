// @vitest-environment jsdom
import { readFileSync } from "node:fs";
import { clearMocks, mockIPC } from "@tauri-apps/api/mocks";
import { afterEach, expect, it, vi } from "vitest";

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
    expect(footer?.textContent).toBe(`v${version}`);
  },
);
