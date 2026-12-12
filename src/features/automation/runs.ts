import type { RunInfo } from "@/types";

/** The backend keeps this many finished runs besides the active ones. */
const KEPT_FINISHED_RUNS = 20;

export function isActive(run: RunInfo): boolean {
  return run.status === "running" || run.status === "stopping";
}

/** Applies a changed run to the list, dropping finished runs the backend no longer keeps. */
export function applyRunChange(runs: RunInfo[], changed: RunInfo): RunInfo[] {
  return pruneFinished(upsertRun(runs, changed));
}

function upsertRun(runs: RunInfo[], changed: RunInfo): RunInfo[] {
  const exists = runs.some((run) => run.id === changed.id);
  return exists ? runs.map((run) => (run.id === changed.id ? changed : run)) : [...runs, changed];
}

/** Keeps every active run and the most recently started finished ones. */
function pruneFinished(runs: RunInfo[]): RunInfo[] {
  const kept = new Set(
    runs
      .filter((run) => !isActive(run))
      .sort((a, b) => b.startedAt - a.startedAt)
      .slice(0, KEPT_FINISHED_RUNS)
      .map((run) => run.id),
  );
  return runs.filter((run) => isActive(run) || kept.has(run.id));
}
