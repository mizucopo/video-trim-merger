// @vitest-environment jsdom

import { invoke, Resource } from "@tauri-apps/api/core";
import { check, type Update } from "@tauri-apps/plugin-updater";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { startUpdater } from "../src/lib/updater.js";

vi.mock("@tauri-apps/api/core", { spy: true });
vi.mock("@tauri-apps/plugin-updater", () => ({ check: vi.fn() }));

// jsdom implements the open attribute but omits the native dialog methods.
Object.defineProperties(HTMLDialogElement.prototype, {
  showModal: {
    value(this: HTMLDialogElement) {
      this.open = true;
    },
  },
  close: {
    value(this: HTMLDialogElement) {
      this.open = false;
    },
  },
});

const checkMock = vi.mocked(check);

const ipc = vi.mocked(invoke);
const legacyKey = "tauri-updater.skipped-version";

function offer(version = "1.2.3") {
  const update = {
    rid: 7,
    version,
    currentVersion: "1.2.2",
    close: vi.fn().mockResolvedValue(undefined),
  };
  checkMock.mockResolvedValueOnce(update as unknown as Update);
  return update;
}

function getButton(label: string): HTMLButtonElement {
  const button = [...document.querySelectorAll("dialog button")].find(
    (item) => item.textContent === label,
  );
  if (!(button instanceof HTMLButtonElement)) throw new Error(`Missing button: ${label}`);
  return button;
}

async function start(isBusy = () => false): Promise<() => void> {
  const refresh = startUpdater(isBusy);
  // Let both the plugin check and the preference command settle.
  await new Promise((resolve) => setTimeout(resolve, 0));
  return refresh;
}

describe("startup updater", () => {
  beforeEach(() => {
    document.body.replaceChildren();
    localStorage.clear();
    vi.resetAllMocks();
    ipc.mockResolvedValue(true);
  });

  it("renders immediately and silently skips an unavailable connection or release", async () => {
    checkMock.mockRejectedValueOnce(new Error("timeout")).mockResolvedValueOnce(null);
    const refresh = startUpdater(() => false);
    expect(document.querySelector("dialog")).toBeNull();
    await Promise.resolve();
    refresh();
    expect(checkMock).toHaveBeenCalledExactlyOnceWith({ timeout: 5_000 });
    await start();
    expect(document.querySelector("dialog")).toBeNull();
    expect(ipc).not.toHaveBeenCalled();
  });

  it("passes the legacy preference to Rust and closes suppressed offers", async () => {
    localStorage.setItem(legacyKey, "1.2.3");
    ipc.mockResolvedValueOnce(false);
    const skipped = offer();
    await start();
    expect(ipc).toHaveBeenCalledExactlyOnceWith("should_offer_update", {
      rid: 7,
      legacySkip: "1.2.3",
    });
    expect(skipped.close).toHaveBeenCalledOnce();
    expect(document.querySelector("dialog")).toBeNull();
    offer("1.2.4+build.7");
    await start();
    expect(document.querySelector("dialog")?.textContent).toContain("1.2.4+build.7");
  });

  it("only skips the displayed version after explicit confirmation and a successful save", async () => {
    const update = offer();
    let busy = true;
    const refresh = await start(() => busy);
    expect(document.querySelector("dialog")).toBeNull();
    busy = false;
    refresh();
    expect(document.querySelector("dialog")?.open).toBe(true);
    ipc.mockRejectedValueOnce(new Error("write failed"));
    getButton("このバージョンはスキップ").click();
    await vi.waitFor(() =>
      expect(document.querySelector("[role=status]")?.textContent).toContain("保存できません"),
    );
    expect(update.close).not.toHaveBeenCalled();
    expect(document.querySelector("dialog")?.open).toBe(true);
    getButton("このバージョンはスキップ").click();
    expect(ipc).toHaveBeenLastCalledWith("skip_update", { rid: 7, version: "1.2.3" });
    expect(getButton("更新して再起動").disabled).toBe(true);
    await vi.waitFor(() => expect(update.close).toHaveBeenCalledOnce());
    expect(document.querySelector("dialog")).toBeNull();
  });

  it("never saves on Later, Escape, or Close", async () => {
    localStorage.setItem(legacyKey, "1.2.0");
    for (const action of ["あとで", "Escape", "閉じる"]) {
      const update = offer();
      await start();
      const dialog = document.querySelector("dialog");
      expect(dialog?.open).toBe(true);
      if (action === "Escape") {
        dialog?.dispatchEvent(new Event("cancel", { cancelable: true }));
      } else {
        getButton(action).click();
      }
      expect(document.querySelector("dialog")).toBeNull();
      expect(update.close).toHaveBeenCalledOnce();
    }
    expect(localStorage.getItem(legacyKey)).toBe("1.2.0");
    expect(ipc.mock.calls.map(([command]) => command)).toEqual(
      Array(3).fill("should_offer_update"),
    );
  });

  it.each([true, false])(
    "requires confirmation after work interrupts a download (still busy: %s)",
    async (stillBusy) => {
      offer();
      let busy = false;
      const refresh = await start(() => busy);
      ipc.mockClear().mockImplementationOnce(async () => {
        busy = true;
        refresh();
        busy = stillBusy;
        refresh();
        return 11;
      });
      getButton("更新して再起動").click();
      await vi.waitFor(() => expect(getButton("更新して再起動").disabled).toBe(false));
      expect(document.querySelector("dialog")?.open).toBe(!stillBusy);
      busy = false;
      refresh();
      expect(document.querySelector("dialog")?.open).toBe(true);
      expect(ipc).toHaveBeenCalledExactlyOnceWith("download_update", { rid: 7 });
      getButton("更新して再起動").click();
      expect(ipc).toHaveBeenLastCalledWith("install_update", { rid: 11 });
    },
  );

  it("does not retry a refused or failed installation until the next click", async () => {
    offer();
    const refresh = await start();
    ipc.mockClear().mockResolvedValueOnce(11).mockRejectedValueOnce("作業中です。");
    getButton("更新して再起動").click();
    await vi.waitFor(() =>
      expect(document.querySelector("[role=status]")?.textContent).toBe("作業中です。"),
    );
    refresh();
    expect(ipc).toHaveBeenCalledTimes(2);
    ipc.mockRejectedValueOnce(new Error("write failed"));
    getButton("更新して再起動").click();
    await vi.waitFor(() =>
      expect(document.querySelector("[role=status]")?.textContent).toContain("適用できません"),
    );
    expect(ipc).toHaveBeenCalledTimes(3);
    expect(ipc).toHaveBeenLastCalledWith("install_update", { rid: 11 });
    getButton("あとで").click();
    expect(Resource.prototype.close).toHaveBeenCalledOnce();
  });

  it("keeps the dialog open after an invalid download signature", async () => {
    offer();
    await start();
    ipc.mockClear().mockRejectedValueOnce(new Error("invalid signature"));
    getButton("更新して再起動").click();
    await vi.waitFor(() =>
      expect(document.querySelector("[role=status]")?.textContent).toContain("適用できません"),
    );
    expect(getButton("更新して再起動").disabled).toBe(false);
    expect(ipc).toHaveBeenCalledExactlyOnceWith("download_update", { rid: 7 });
  });
});
