import { describe, expect, it } from "vitest";
import { addRange, moveClip, outputName, resizeRange, type Clip } from "../../src/lib/edits";

function clip(id: number, captureDay: string | null): Clip {
  return {
    id,
    captureDay,
    capturedAt: null,
    name: `${id}.mp4`,
    relativePath: `${id}.mp4`,
    duration: 10,
    width: 1920,
    height: 1080,
  };
}

describe("selection and edit controls", () => {
  it("proposes the earliest capture day independently of export order", () => {
    const videos = [clip(1, "2026-11-20"), clip(2, null), clip(3, "2026-11-19")];
    expect(outputName(videos)).toBe("2026-11-19.mp4");
    expect(outputName([...videos].reverse())).toBe("2026-11-19.mp4");
    expect(outputName([clip(2, null)])).toBe("merged.mp4");
  });

  it("moves a clip and preserves the relative order of the remaining clips", () => {
    expect(moveClip([1, 2, 3, 4], 1, 3)).toEqual([2, 3, 1, 4]);
    expect(moveClip([1, 2, 3, 4], 4, 2)).toEqual([1, 4, 2, 3]);
    expect(moveClip([1, 2], 4, 2)).toEqual([1, 2]);
  });

  it("keeps edited endpoints in bounds and supports manual ranges near the end", () => {
    expect(addRange(9.5, 10)).toEqual({ start: 7, end: 10 });
    expect(addRange(1, 2)).toEqual({ start: 0, end: 2 });
    expect(resizeRange({ start: 2, end: 3 }, "start", 4, 10)).toEqual({ start: 2.99, end: 3 });
    expect(resizeRange({ start: 2, end: 3 }, "end", 12, 10)).toEqual({ start: 2, end: 10 });
  });
});
