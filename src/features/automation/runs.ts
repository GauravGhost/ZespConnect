import type { RunInfo } from "@/types";

export function isActive(run: RunInfo): boolean {
  return run.status === "running" || run.status === "stopping";
}
