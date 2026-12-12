import type { RunLogLine } from "@/types";

/** The backend keeps this many lines per run. */
const MAX_LOG_LINES = 2000;

export function appendLines(lines: RunLogLine[], batch: RunLogLine[]): RunLogLine[] {
  return [...lines, ...batch].slice(-MAX_LOG_LINES);
}

/**
 * Joins the stored log with the lines that arrived while it was read. The first of those may
 * already be its last lines, so the overlap is dropped; repeated lines elsewhere are kept.
 */
export function mergeStored(stored: RunLogLine[], live: RunLogLine[]): RunLogLine[] {
  return appendLines(stored, live.slice(overlapLength(stored, live)));
}

function overlapLength(stored: RunLogLine[], live: RunLogLine[]): number {
  for (let size = Math.min(stored.length, live.length); size > 0; size--) {
    const start = stored.length - size;
    if (live.slice(0, size).every((line, index) => isSameLine(line, stored[start + index]))) {
      return size;
    }
  }
  return 0;
}

function isSameLine(a: RunLogLine, b: RunLogLine): boolean {
  return a.at === b.at && a.text === b.text;
}
