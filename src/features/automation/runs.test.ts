import { describe, expect, it } from "vitest";

import type { RunInfo, RunStatus } from "@/types";
import { applyRunChange } from "./runs";

function run(id: string, startedAt: number, status: RunStatus): RunInfo {
  return {
    id,
    script: "auto-clicker",
    title: "Auto clicker",
    serial: "phone",
    status,
    startedAt,
    endedAt: status === "running" ? null : startedAt + 1,
    actions: 0,
    error: null,
  };
}

describe("applyRunChange", () => {
  it("adds a new run and replaces a known one", () => {
    const started = applyRunChange([], run("a", 1, "running"));
    expect(started).toEqual([run("a", 1, "running")]);
    expect(applyRunChange(started, run("a", 1, "stopped"))).toEqual([run("a", 1, "stopped")]);
  });

  it("keeps active runs and the 20 most recent finished ones", () => {
    const finished = Array.from({ length: 20 }, (_, index) =>
      run(`done-${index}`, index, "finished"),
    );
    const runs = [run("active", 0, "running"), ...finished];

    const result = applyRunChange(runs, run("newest", 100, "failed"));

    const ids = result.map((item) => item.id);
    expect(ids).toHaveLength(21);
    expect(ids).toContain("active");
    expect(ids).toContain("newest");
    expect(ids).not.toContain("done-0");
  });
});
