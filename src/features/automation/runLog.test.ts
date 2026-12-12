import { describe, expect, it } from "vitest";

import type { RunLogLine } from "@/types";
import { appendLines, mergeStored } from "./runLog";

function line(at: number, text = `line ${at}`): RunLogLine {
  return { id: "run", at, text };
}

describe("appendLines", () => {
  it("keeps the last 2000 lines", () => {
    const lines = Array.from({ length: 1990 }, (_, index) => line(index));
    const batch = Array.from({ length: 20 }, (_, index) => line(1990 + index));

    const result = appendLines(lines, batch);

    expect(result).toHaveLength(2000);
    expect(result[0].at).toBe(10);
    expect(result[result.length - 1].at).toBe(2009);
  });
});

describe("mergeStored", () => {
  it("drops live lines the stored log already ends with", () => {
    expect(mergeStored([line(1), line(2), line(3)], [line(2), line(3), line(4)])).toEqual([
      line(1),
      line(2),
      line(3),
      line(4),
    ]);
  });

  it("keeps repeated lines that are new", () => {
    const stored = [line(1, "x"), line(2, "x")];
    const live = [line(2, "x"), line(3, "x"), line(4, "x")];

    expect(mergeStored(stored, live)).toEqual([
      line(1, "x"),
      line(2, "x"),
      line(3, "x"),
      line(4, "x"),
    ]);
  });

  it("appends everything when nothing overlaps", () => {
    expect(mergeStored([line(1)], [line(5)])).toEqual([line(1), line(5)]);
    expect(mergeStored([], [line(5)])).toEqual([line(5)]);
  });
});
