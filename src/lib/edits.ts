export type Clip = {
  id: number;
  name: string;
  relativePath: string;
  duration: number;
  previewOffset?: number;
  width: number;
  height: number;
  captureDay: string | null;
  capturedAt: string | null;
};

export type Range = { start: number; end: number };
export type Exclusion = Range & { kind: "cap" | "manual"; reason?: string };

export function outputName(clips: readonly Clip[]): string {
  const earliest = clips.reduce<string | null>((first, clip) => {
    const day = clip.captureDay;
    return day && (first === null || day < first) ? day : first;
  }, null);
  return earliest ? `${earliest}.mp4` : "merged.mp4";
}

export function moveClip(ids: readonly number[], from: number, to: number): number[] {
  if (!ids.includes(from) || !ids.includes(to) || from === to) return [...ids];
  const next = ids.filter((id) => id !== from);
  next.splice(ids.indexOf(to), 0, from);
  return next;
}

export function addRange(position: number, duration: number): Range {
  const length = Math.min(3, duration);
  const start = Math.min(Math.max(0, position), duration - length);
  return { start, end: start + length };
}

export function resizeRange(
  range: Range,
  edge: "start" | "end",
  time: number,
  duration: number,
): Range {
  if (!Number.isFinite(time)) return range;
  const minimum = Math.min(0.01, duration);
  return edge === "start"
    ? { start: Math.max(0, Math.min(time, Math.max(0, range.end - minimum))), end: range.end }
    : { start: range.start, end: Math.min(duration, Math.max(time, range.start + minimum)) };
}

export function formatTime(seconds: number, precision = false): string {
  const scaled = Math.max(0, Number.isFinite(seconds) ? seconds : 0) * 100;
  const centiseconds = Math.floor(scaled + Number.EPSILON * scaled);
  const hours = Math.floor(centiseconds / 360000);
  const minutes = Math.floor(centiseconds / 6000) % 60;
  const wholeSeconds = Math.floor(centiseconds / 100) % 60;
  const base = [hours, minutes, wholeSeconds]
    .map((value) => String(value).padStart(2, "0"))
    .join(":");
  return precision ? `${base}.${String(centiseconds % 100).padStart(2, "0")}` : base;
}
