import { invoke } from "@tauri-apps/api/core";

export type ToolPaths = { ffmpeg: string; ffprobe: string };
type GpuStatus = { available: boolean; message: string };
type CheckResult = { message: string; warning: string | null; gpu: GpuStatus | null };

type Options = {
  paths: ToolPaths;
  onChange: (paths: ToolPaths) => void;
  onApply: () => void;
  onGpu: (status: GpuStatus | null) => void;
};

function field(tool: keyof ToolPaths) {
  return {
    tool,
    input: document.querySelector<HTMLInputElement>(`#${tool}-path`)!,
    browse: document.querySelector<HTMLButtonElement>(`#browse-${tool}`)!,
    check: document.querySelector<HTMLButtonElement>(`#check-${tool}-path`)!,
    result: document.querySelector<HTMLElement>(`#${tool}-path-result`)!,
  };
}

export function mountMediaToolSettings({ paths, onChange, onApply, onGpu }: Options) {
  const fields = [field("ffmpeg"), field("ffprobe")];
  let choosing = false;

  for (const { tool, input, browse, check, result } of fields) {
    input.value = paths[tool];

    function edit() {
      // Each check compares both tools. A new snapshot also invalidates edits undone in flight.
      paths = { ...paths, [tool]: input.value };
      for (const row of fields) {
        row.check.removeAttribute("aria-disabled");
        row.result.hidden = true;
        row.result.textContent = "";
      }
      onChange(paths);
    }

    function show(state: "pending" | "verified" | "failed", message: string) {
      result.dataset.state = state;
      result.textContent = message;
      result.hidden = false;
    }

    input.addEventListener("input", edit);
    input.addEventListener("change", onApply);
    input.addEventListener("keydown", (event) => {
      if (event.key === "Enter" && !event.isComposing) onApply();
    });
    browse.addEventListener("click", async () => {
      if (choosing) return;
      choosing = true;
      const snapshot = paths;
      try {
        const path = await invoke<string | null>("choose_tool", { tool });
        if (snapshot !== paths || browse.disabled) return;
        browse.focus();
        if (path !== null && path !== input.value) {
          input.value = path;
          edit();
          onApply();
        }
      } catch (error) {
        if (snapshot === paths) show("failed", String(error));
      } finally {
        choosing = false;
      }
    });

    check.addEventListener("click", async () => {
      // Keep keyboard focus on the plug while suppressing repeated activation.
      if (check.hasAttribute("aria-disabled")) return;
      onApply();
      check.setAttribute("aria-disabled", "true");
      const snapshot = paths;
      show("pending", "確認中…");
      if (tool === "ffmpeg") onGpu(null);
      try {
        const response = await invoke<CheckResult>("check_tool", { tool, paths });
        if (snapshot !== paths) return;
        show("verified", response.message);
        if (response.warning) {
          const warning = document.createElement("span");
          warning.className = "media-tool-warning";
          warning.textContent = response.warning;
          result.append(warning);
        }
        if (tool === "ffmpeg") onGpu(response.gpu);
      } catch (error) {
        if (snapshot !== paths) return;
        show("failed", String(error));
        if (tool === "ffmpeg") onGpu({ available: false, message: String(error) });
      } finally {
        if (snapshot === paths) check.removeAttribute("aria-disabled");
      }
    });
  }

  function setDisabled(disabled: boolean) {
    for (const { input, browse, check } of fields) {
      input.disabled = browse.disabled = check.disabled = disabled;
    }
  }

  return { setDisabled };
}
