import { describe, expect, it } from "vitest";
import { addRange, moveClip, resizeRange } from "../../src/lib/edits";

describe("selection and edit controls", () => {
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
