// @vitest-environment jsdom

import { invoke, Resource } from "@tauri-apps/api/core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { mountGui } from "../src/lib/tauri-gui.js";
import { startUpdater } from "../src/lib/updater.js";

vi.mock("@tauri-apps/api/core", { spy: true });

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
      this.dispatchEvent(new Event("close"));
    },
  },
});

function getButton(label: string): HTMLButtonElement {
  const button = [...document.querySelectorAll("dialog button")].find(
    (item) => (item.getAttribute("aria-label") ?? item.textContent) === label,
  );
  if (!(button instanceof HTMLButtonElement)) throw new Error(`Missing button: ${label}`);
  return button;
}

const ipc = vi.mocked(invoke);
const close = vi.mocked(Resource.prototype.close);
const offer = { rid: 7, currentVersion: "1.2.2", version: "1.2.3", skipped: false };
const label = "ダウンロード";
const status = () => document.querySelector("[role=status]")?.textContent;

async function start(isBusy = () => false, options = {}): Promise<() => void> {
  const refresh = startUpdater(isBusy, options);
  await new Promise((resolve) => setTimeout(resolve, 0));
  return refresh;
}

describe("ZIP updater", () => {
  beforeEach(() => {
    document.body.replaceChildren();
    localStorage.clear();
    vi.resetAllMocks();
    close.mockResolvedValue(undefined);
    ipc.mockResolvedValue(offer);
  });

  it("does not interrupt startup if offline or no newer version is available", async () => {
    ipc.mockRejectedValueOnce(new Error("timeout")).mockResolvedValueOnce(null);
    await start();
    await start();
    expect(document.querySelector("dialog")).toBeNull();
  });

  describe("manual checks", () => {
    let gui: ReturnType<typeof mountGui>;
    const click = () => gui.versionBadge.querySelector("button")!.click();

    beforeEach(() => {
      gui = mountGui({
        main: document.body,
        header: document.createElement("header"),
        version: offer.currentVersion,
      });
    });
    afterEach(() => gui.dispose());

    it("reports a confirmed current version separately from a failed retry", async () => {
      ipc.mockResolvedValue(null);
      await start(undefined, { gui });
      expect(document.querySelector("dialog")).toBeNull();
      click();
      click();
      await vi.waitFor(() => expect(getButton("OK").autofocus).toBe(true));
      const notice = document.querySelector(".gui-notice")!;
      expect(notice.textContent).toContain("最新版を使用しています");
      expect(notice.textContent).toContain("現在のバージョン：v1.2.2");
      click();
      expect(ipc).toHaveBeenCalledTimes(2);
      getButton("OK").click();
      ipc.mockRejectedValueOnce(new Error("timeout"));
      click();
      await vi.waitFor(() => expect(getButton("OK")).toBeDefined());
      expect(document.querySelector(".gui-notice")?.textContent).toContain(
        "バージョンを確認できませんでした",
      );
      expect(document.body.textContent).not.toContain("最新版を使用しています");
      expect(ipc).toHaveBeenCalledTimes(3);
    });

    it.each([
      { result: null, title: "最新版を使用しています", dismiss: "OK" },
      { result: new Error("timeout"), title: "バージョンを確認できませんでした", dismiss: "OK" },
      { result: offer, title: "新しいバージョンがあります", dismiss: "あとで" },
    ])("shows $title once after work finishes", async ({ result, title, dismiss }) => {
      let busy = false;
      ipc.mockRejectedValueOnce(new Error("offline"));
      const refresh = await start(() => busy, { gui });
      expect(document.querySelector("dialog")).toBeNull();

      let respond!: () => void;
      ipc.mockImplementationOnce(
        () =>
          new Promise((resolve, reject) => {
            respond = () => (result instanceof Error ? reject(result) : resolve(result));
          }),
      );
      click();
      busy = true;
      refresh();
      respond();
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(document.querySelector("dialog")).toBeNull();
      click();
      refresh();
      expect(document.querySelector("dialog")).toBeNull();
      expect(ipc).toHaveBeenCalledTimes(2);

      busy = false;
      refresh();
      refresh();
      click();
      expect(document.querySelectorAll("dialog[open]")).toHaveLength(1);
      expect(document.querySelector("dialog h2")?.textContent).toBe(title);
      getButton(dismiss).click();
      refresh();
      expect(document.querySelector("dialog")).toBeNull();
      expect(ipc).toHaveBeenCalledTimes(2);
    });

    it("can download a skipped version without clearing the startup preference", async () => {
      const key = "tauri-updater.skipped-version";
      localStorage.setItem(key, "1.2.1");
      await start();
      ipc.mockResolvedValueOnce(undefined);
      getButton("このバージョンはスキップ").click();
      await vi.waitFor(() => expect(close).toHaveBeenCalledOnce());

      ipc.mockResolvedValue({ ...offer, skipped: true });
      await start(undefined, { gui });
      expect(document.querySelector("dialog")).toBeNull();
      expect(close).toHaveBeenCalledTimes(2);
      click();
      await vi.waitFor(() => expect(getButton(label)).toBeDefined());
      getButton("あとで").click();
      click();
      await vi.waitFor(() => expect(getButton(label)).toBeDefined());
      expect(document.querySelector("#app-update-dialog")?.textContent).toContain(offer.version);
      expect(ipc.mock.calls.map(([command]) => command)).toEqual([
        "check_update",
        "skip_update",
        "check_update",
        "check_update",
        "check_update",
      ]);
      ipc.mockResolvedValueOnce("/Downloads/app.zip");
      getButton(label).click();
      expect(ipc).toHaveBeenLastCalledWith("download_update", { rid: offer.rid });
      await vi.waitFor(() => expect(status()).toContain("app.zip"));
      getButton("閉じる").click();
      expect(localStorage.getItem(key)).toBe("1.2.1");
      await start();
      expect(document.querySelector("dialog")).toBeNull();
      expect(close).toHaveBeenCalledTimes(5);
    });

    it("shares an in-flight startup check and its deferred dialog with repeated clicks", async () => {
      let busy = true;
      ipc.mockResolvedValue({ ...offer, skipped: true });
      const refresh = startUpdater(() => busy, { gui });
      click();
      click();
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(document.querySelector("dialog")).toBeNull();
      click();
      busy = false;
      refresh();
      click();
      expect(ipc).toHaveBeenCalledOnce();
      expect(document.querySelectorAll("#app-update-dialog[open]")).toHaveLength(1);
      getButton("あとで").click();
      expect(close).toHaveBeenCalledOnce();
    });
  });

  it.each(["あとで", "Escape"])("dismisses on %s without an update action", async (action) => {
    const refresh = await start();
    const dialog = document.querySelector("dialog")!;
    expect([...dialog.querySelectorAll("button")].map((button) => button.textContent)).toEqual([
      "あとで",
      "このバージョンはスキップ",
      label,
    ]);
    expect(getButton("あとで").autofocus).toBe(true);
    if (action === "Escape") dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
    else getButton(action).click();
    refresh();
    expect(document.querySelector("dialog")).toBeNull();
    expect(ipc.mock.calls).toEqual([["check_update", { legacySkip: null }]]);
    expect(close).toHaveBeenCalledOnce();
  });

  it("defers while busy, reads legacy skips and persists only an explicit skip", async () => {
    localStorage.setItem("tauri-updater.skipped-version", "1.2.1");
    let busy = true;
    const refresh = await start(() => busy);
    expect(ipc).toHaveBeenCalledWith("check_update", { legacySkip: "1.2.1" });
    expect(document.querySelector("dialog")).toBeNull();
    busy = false;
    refresh();
    const skip = getButton("このバージョンはスキップ");
    ipc.mockRejectedValueOnce("write failed");
    skip.click();
    const dialog = document.querySelector("dialog")!;
    expect(getButton("あとで").disabled).toBe(true);
    dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
    expect(dialog.open).toBe(true);
    expect(close).not.toHaveBeenCalled();
    await vi.waitFor(() => expect(status()).toContain("保存できませんでした"));
    skip.click();
    expect(ipc).toHaveBeenLastCalledWith("skip_update", { rid: 7, version: "1.2.3" });
    await vi.waitFor(() => expect(close).toHaveBeenCalledOnce());
    refresh();
    expect(document.querySelector("dialog")).toBeNull();
  });

  it("reports only the saved file, with no installation, restart or browser action", async () => {
    await start();
    const download = getButton(label);
    const path = "/Downloads/Test <App> $&.zip";
    ipc.mockResolvedValueOnce(path);
    download.click();
    download.click();
    expect(status()).toContain("ダウンロード中");
    await vi.waitFor(() => expect(status()).toContain("保存しました"));
    expect(status()).toContain(path);
    expect(download.disabled).toBe(true);
    expect(ipc.mock.calls).toEqual([
      ["check_update", { legacySkip: null }],
      ["download_update", { rid: 7 }],
    ]);
    getButton("閉じる").click();
    expect(close).toHaveBeenCalledOnce();
  });

  it("returns silently after cancelling Save As and allows retry with a custom name", async () => {
    await start();
    const dialog = document.querySelector("dialog")!;
    const initialText = dialog.textContent;
    const button = getButton(label);
    ipc.mockResolvedValueOnce(null);
    button.click();
    await vi.waitFor(() => expect(button.disabled).toBe(false));
    expect(dialog.open).toBe(true);
    expect(status()).toBe("");
    expect(dialog.textContent).toBe(initialText);
    expect(document.querySelector<HTMLElement>("[role=status]")?.dataset.error).toBe("false");
    expect(close).not.toHaveBeenCalled();
    ipc.mockResolvedValueOnce("/custom/別名.zip");
    button.click();
    await vi.waitFor(() => expect(status()).toBe("ZIP を保存しました。/custom/別名.zip"));
    expect(ipc).toHaveBeenLastCalledWith("download_update", { rid: 7 });
  });

  it("keeps a failed download retryable and refreshes the selected language", async () => {
    let locale = "ja";
    const refresh = await start(() => false, {
      getLocale: () => locale,
      translate: (message: string) => (locale === "ja" ? message : "en " + message),
    });
    ipc.mockRejectedValueOnce("対応する ZIP がありません。");
    getButton(label).click();
    await vi.waitFor(() => expect(status()).toContain("ありません"));
    locale = "en";
    refresh();
    expect(status()).toBe("en 対応する ZIP がありません。");
    ipc.mockResolvedValueOnce("saved.zip");
    getButton("en " + label).click();
    await vi.waitFor(() => expect(status()).toContain("saved.zip"));
  });

  it.each(["cancel", "escape"])("closes the active Rust resource on %s", async (action) => {
    const refresh = await start();
    let reject!: (error: string) => void;
    ipc.mockImplementationOnce(
      () =>
        new Promise((_, fail) => {
          reject = fail;
        }),
    );
    getButton(label).click();
    const dialog = document.querySelector("dialog")!;
    if (action === "cancel") getButton("キャンセル").click();
    else dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
    expect(close).toHaveBeenCalledOnce();
    reject("ダウンロードをキャンセルしました。");
    await Promise.resolve();
    refresh();
    expect(dialog.isConnected).toBe(false);
    expect(dialog.textContent).not.toContain("保存しました");
  });
});
