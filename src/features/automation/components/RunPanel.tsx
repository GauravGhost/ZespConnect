import { FileText, Loader2, Square } from "lucide-react";

import { Elapsed } from "@/components/app/Elapsed";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { formatElapsed } from "@/lib/format";
import { cn } from "@/lib/utils";
import type { RunInfo, RunStatus } from "@/types";

const STATUS_LABELS: Record<RunStatus, string> = {
  running: "Running",
  stopping: "Stopping",
  finished: "Finished",
  stopped: "Stopped",
  failed: "Failed",
};

const STATUS_VARIANTS: Record<RunStatus, "default" | "secondary" | "success" | "destructive"> = {
  running: "default",
  stopping: "secondary",
  finished: "success",
  stopped: "secondary",
  failed: "destructive",
};

export function ActiveRunCard({
  run,
  stopping,
  onStop,
}: {
  run: RunInfo;
  stopping: boolean;
  onStop: () => void;
}) {
  return (
    <div className="bg-primary-container/40 flex items-center gap-3 rounded-[1.25rem] p-3">
      <div className="min-w-0 flex-1">
        <p className="truncate text-sm font-medium">{run.title}</p>
        <p className="text-muted-foreground text-xs">
          <Badge variant={STATUS_VARIANTS[run.status]}>{STATUS_LABELS[run.status]}</Badge>{" "}
          <Elapsed since={run.startedAt} /> · {run.actions} actions
        </p>
      </div>
      <Button
        variant="destructive"
        size="sm"
        onClick={onStop}
        disabled={stopping || run.status === "stopping"}
      >
        {stopping ? <Loader2 className="animate-spin" /> : <Square />}
        Stop
      </Button>
    </div>
  );
}

export function RecentRuns({
  runs,
  viewedId,
  onView,
}: {
  runs: RunInfo[];
  viewedId: string | null;
  onView: (id: string) => void;
}) {
  if (runs.length === 0) return null;
  return (
    <ul className="space-y-1">
      {runs.map((run) => (
        <li key={run.id}>
          <button
            type="button"
            aria-pressed={run.id === viewedId}
            onClick={() => onView(run.id)}
            className={cn(
              "flex w-full items-center gap-2 rounded-xl px-3 py-1.5 text-left text-xs transition-colors",
              run.id === viewedId ? "bg-muted" : "hover:bg-muted/60",
            )}
          >
            <span className="min-w-0 flex-1 truncate">
              {new Date(run.startedAt).toLocaleString()}
            </span>
            <span className="text-muted-foreground tabular-nums">{runDuration(run)}</span>
            <Badge variant={STATUS_VARIANTS[run.status]}>{STATUS_LABELS[run.status]}</Badge>
          </button>
          {run.error ? (
            <p className="text-destructive px-3 pb-1 text-xs break-words">{run.error}</p>
          ) : null}
        </li>
      ))}
    </ul>
  );
}

function runDuration(run: RunInfo): string {
  return run.endedAt === null ? "-" : formatElapsed(run.endedAt - run.startedAt);
}

export function AuditButton({ onClick }: { onClick: (() => void) | null }) {
  return (
    <Button variant="ghost" size="sm" onClick={onClick ?? undefined} disabled={!onClick}>
      <FileText />
      Show audit log
    </Button>
  );
}
