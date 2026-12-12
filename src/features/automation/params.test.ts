import { describe, expect, it } from "vitest";

import type { ScriptParam } from "@/types";
import { initialValues, toArgs } from "./params";

function param(overrides: Partial<ScriptParam>): ScriptParam {
  return {
    key: "p",
    label: "Value",
    type: "text",
    default: "",
    min: null,
    max: null,
    ...overrides,
  };
}

describe("initialValues", () => {
  it("fills every kind from its default", () => {
    const params = [
      param({ key: "n", type: "number", default: 100 }),
      param({ key: "t", type: "text", default: "hi" }),
      param({ key: "b", type: "boolean", default: true }),
      param({ key: "pt", type: "point", default: [540, 1200] }),
      param({ key: "l", type: "textList", default: ["a", "b"] }),
    ];
    expect(initialValues(params)).toEqual({
      n: "100",
      t: "hi",
      b: true,
      pt: "540, 1200",
      l: "a, b",
    });
  });
});

describe("toArgs", () => {
  const point = param({ key: "pt", label: "Where", type: "point" });

  it("accepts points with or without spaces", () => {
    expect(toArgs([point], { pt: "540,1200" })).toEqual({ args: { pt: [540, 1200] } });
    expect(toArgs([point], { pt: " 540 , 1200 " })).toEqual({ args: { pt: [540, 1200] } });
  });

  it("rejects points that are not two non-negative integers", () => {
    for (const text of ["540", "-1, 4", "1, 2, 3", "1.5, 2", "a, b"]) {
      expect(toArgs([point], { pt: text })).toEqual({ error: expect.stringContaining("Where") });
    }
  });

  it("parses numbers and checks their range", () => {
    const number = param({ key: "n", label: "Delay", type: "number", min: 16, max: 100 });
    expect(toArgs([number], { n: " 50 " })).toEqual({ args: { n: 50 } });
    expect(toArgs([number], { n: "" })).toEqual({ error: expect.stringContaining("Delay") });
    expect(toArgs([number], { n: "12a" })).toEqual({ error: expect.stringContaining("Delay") });
    expect(toArgs([number], { n: "5" })).toEqual({ error: expect.stringContaining("Delay") });
    expect(toArgs([number], { n: "101" })).toEqual({ error: expect.stringContaining("Delay") });
  });

  it("rejects numbers with a fraction", () => {
    const number = param({ key: "n", label: "Delay", type: "number" });
    expect(toArgs([number], { n: "1.5" })).toEqual({ error: "Delay: must be a whole number" });
    expect(toArgs([number], { n: "2.0" })).toEqual({ args: { n: 2 } });
  });

  it("splits text lists, trimming and dropping empties", () => {
    const list = param({ key: "l", type: "textList" });
    expect(toArgs([list], { l: " a, b ,, c ," })).toEqual({ args: { l: ["a", "b", "c"] } });
  });

  it("passes text and booleans through", () => {
    const params = [param({ key: "t", type: "text" }), param({ key: "b", type: "boolean" })];
    expect(toArgs(params, { t: "x", b: false })).toEqual({ args: { t: "x", b: false } });
  });
});
