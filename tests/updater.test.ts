// @vitest-environment jsdom

import { invoke, Resource } from "@tauri-apps/api/core";
import { check, type Update } from "@tauri-apps/plugin-updater";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { createUpdateDialog } from "../src/lib/update-dialog.js";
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
    (item) => (item.getAttribute("aria-label") ?? item.textContent) === label,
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

  it("labels both versions, separates Close and focuses Later by default", async () => {
    offer();
    await start();
    const dialog = document.querySelector("dialog")!;
    const heading = dialog.querySelector("h2")!;
    expect(heading.id).toBe("tauri-updater-title");
    expect(dialog.getAttribute("aria-labelledby")).toBe(heading.id);
    expect(heading.textContent).toBe("新しいバージョンがあります");
    expect(dialog.querySelector("header p")?.textContent).toBe("アップデート");
    expect(dialog.querySelector("header button")).toBe(getButton("閉じる"));
    expect(getButton("閉じる").textContent).toBe("×");
    expect([...dialog.querySelectorAll("dt, dd")].map((node) => node.textContent)).toEqual([
      "現在のバージョン",
      "1.2.2",
      "新しいバージョン",
      "1.2.3",
    ]);
    expect([...dialog.querySelectorAll("footer button")]).toEqual([
      getButton("このバージョンはスキップ"),
      getButton("あとで"),
      getButton("更新して再起動"),
    ]);
    expect(dialog.querySelector("[autofocus]")).toBe(getButton("あとで"));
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
      const refresh = await start();
      const dialog = document.querySelector("dialog");
      expect(dialog?.open).toBe(true);
      if (action === "Escape") {
        dialog?.dispatchEvent(new Event("cancel", { cancelable: true }));
      } else {
        getButton(action).click();
      }
      refresh();
      expect(document.querySelector("dialog")).toBeNull();
      expect(update.close).toHaveBeenCalledOnce();
    }
    expect(localStorage.getItem(legacyKey)).toBe("1.2.0");
    expect(ipc.mock.calls.map(([command]) => command)).toEqual(
      Array(3).fill("should_offer_update"),
    );
  });

  it("blocks dismissal and repeated actions until installation settles", async () => {
    const update = offer();
    await start();
    let failInstall!: (error: string) => void;
    ipc
      .mockClear()
      .mockResolvedValueOnce(11)
      .mockImplementationOnce(
        () =>
          new Promise((_, reject) => {
            failInstall = reject;
          }),
      );
    getButton("更新して再起動").click();
    await vi.waitFor(() => expect(ipc).toHaveBeenLastCalledWith("install_update", { rid: 11 }));
    const dialog = document.querySelector("dialog")!;
    expect(dialog.querySelector("[role=status]")?.textContent).toBe("アップデート中…");
    for (const button of dialog.querySelectorAll("button")) {
      expect(button.disabled).toBe(true);
      button.click();
    }
    expect(dialog.dispatchEvent(new Event("cancel", { cancelable: true }))).toBe(false);
    expect(dialog.open).toBe(true);
    expect(update.close).not.toHaveBeenCalled();
    expect(ipc).toHaveBeenCalledTimes(2);
    failInstall("失敗");
    await vi.waitFor(() => expect(getButton("閉じる").disabled).toBe(false));
    expect(dialog.querySelector("[role=status]")?.textContent).toBe("失敗");
  });

  it("refreshes the current progress and saved error in the selected language", async () => {
    offer();
    let locale = "ja";
    let busy = false;
    const refresh = startUpdater(() => busy, {
      appName: "Test <App>",
      macosLaunchApproval: true,
      getLocale: () => locale,
      translate: (message) => (locale === "ja" ? message : `en ${message}`),
      formatError: (error) => (locale === "ja" ? String(error) : "Install failed"),
    });
    await vi.waitFor(() => expect(document.querySelector("dialog")?.open).toBe(true));
    const dialog = document.querySelector("dialog")!;
    expect(dialog.querySelector("[role=note]")?.textContent).toContain("Test <App>");
    let failDownload!: (error: string) => void;
    ipc.mockImplementationOnce(
      () =>
        new Promise((_, reject) => {
          failDownload = reject;
        }),
    );
    getButton("更新して再起動").click();
    locale = "en";
    refresh();
    expect(dialog.lang).toBe("en");
    expect(getButton("en 閉じる").disabled).toBe(true);
    expect(dialog.querySelector("[role=status]")?.textContent).toBe("en アップデート中…");
    failDownload("適用失敗");
    await vi.waitFor(() =>
      expect(dialog.querySelector("[role=status]")?.textContent).toBe("Install failed"),
    );
    busy = true;
    refresh();
    locale = "ja";
    busy = false;
    refresh();
    expect(dialog.open).toBe(true);
    expect(dialog.lang).toBe("ja");
    expect(dialog.querySelector("[role=status]")?.textContent).toBe("適用失敗");
    expect(dialog.querySelector<HTMLElement>("[role=note]")?.hidden).toBe(true);
    expect(getButton("あとで").disabled).toBe(false);
    expect(checkMock).toHaveBeenCalledOnce();
  });

  it("supports a product release page without running the plugin or saving a skip", async () => {
    const onDismiss = vi.fn();
    const onSkip = vi.fn();
    const refresh = createUpdateDialog({
      currentVersion: "1.0",
      version: "2.0",
      isBusy: () => false,
      macosLaunchApproval: false,
      primaryLabel: "リリースページを開く",
      onPrimary: async () => "dismiss",
      onSkip,
      onDismiss,
    });
    expect(document.querySelector<HTMLElement>("[role=note]")?.hidden).toBe(true);
    getButton("リリースページを開く").click();
    await vi.waitFor(() => expect(onDismiss).toHaveBeenCalledOnce());
    refresh();
    expect(document.querySelector("dialog")).toBeNull();
    expect(onSkip).not.toHaveBeenCalled();
    expect(ipc).not.toHaveBeenCalled();
  });

  it("allows only dismissal after an update that needs a manual restart", async () => {
    createUpdateDialog({
      currentVersion: "1.0",
      version: "2.0",
      isBusy: () => false,
      onPrimary: async ({ progress }) => {
        progress("手動で開き直してください。");
        return "closeOnly";
      },
      onSkip: vi.fn(),
    });
    getButton("更新して再起動").click();
    await vi.waitFor(() => expect(getButton("閉じる").disabled).toBe(false));
    expect(getButton("更新して再起動").disabled).toBe(true);
    expect(getButton("このバージョンはスキップ").disabled).toBe(true);
    expect(document.querySelector("[role=status]")?.textContent).toBe("手動で開き直してください。");
    getButton("閉じる").click();
    expect(document.querySelector("dialog")).toBeNull();
  });

  it("keeps all actions locked while the app restarts", async () => {
    createUpdateDialog({
      currentVersion: "1.0",
      version: "2.0",
      isBusy: () => false,
      onPrimary: async ({ progress }) => {
        progress("再起動しています…");
        return "restarting";
      },
      onSkip: vi.fn(),
    });
    getButton("更新して再起動").click();
    await Promise.resolve();
    const dialog = document.querySelector("dialog")!;
    dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
    expect(dialog.open).toBe(true);
    expect(dialog.querySelector("[role=status]")?.textContent).toBe("再起動しています…");
    expect(dialog.querySelectorAll("button:disabled")).toHaveLength(4);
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
