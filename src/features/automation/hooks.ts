import { useMutation, useMutationState, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { toast } from "sonner";

import { useBackendEvents } from "@/hooks/useBackendEvents";
import { events } from "@/lib/events";
import { errorMessage, ipc } from "@/lib/ipc";
import type { RunInfo, RunLogLine, ScriptSummary, StartRun } from "@/types";
import { appendLines, mergeStored } from "./runLog";
import { applyRunChange } from "./runs";

const SCRIPTS_KEY = ["automation-scripts"];
const RUNS_KEY = ["automation-runs"];
const STOP_RUN_KEY = ["automation-stop-run"];

export function useScripts() {
  return useQuery({ queryKey: SCRIPTS_KEY, queryFn: ipc.automation.scripts });
}

/** Runs, newest first, kept current by the backend's change events. */
export function useRuns() {
  const queryClient = useQueryClient();
  const query = useQuery({ queryKey: RUNS_KEY, queryFn: ipc.automation.runs });

  useBackendEvents((track) => {
    track(
      events.automationRunChanged((event) => {
        queryClient.setQueryData<RunInfo[]>(RUNS_KEY, (runs = []) =>
          applyRunChange(runs, event.payload),
        );
      }),
    );
  }, []);

  return { ...query, data: sortNewestFirst(query.data ?? []) };
}

function sortNewestFirst(runs: RunInfo[]): RunInfo[] {
  return [...runs].sort((a, b) => b.startedAt - a.startedAt);
}

/**
 * The log of one run: what the backend kept, then the batches of lines that arrive while it is
 * shown. The listener is registered before the stored log is read, and lines that arrive
 * meanwhile are held back and merged in, so none falls in the gap.
 */
export function useRunLog(id: string | null): RunLogLine[] {
  const [log, setLog] = useState<{ id: string | null; lines: RunLogLine[] }>({ id, lines: [] });

  useEffect(() => {
    if (!id) return;
    let current = true;
    let loaded = false;
    const early: RunLogLine[] = [];
    let unlisten: (() => void) | undefined;

    const onBatch = (batch: RunLogLine[]) => {
      const lines = batch.filter((line) => line.id === id);
      if (!current || lines.length === 0) return;
      if (loaded) setLog((log) => ({ id, lines: appendLines(log.lines, lines) }));
      else early.push(...lines);
    };

    events
      .automationRunLog((event) => onBatch(event.payload))
      .then(async (stop) => {
        if (!current) return stop();
        unlisten = stop;
        const stored = await ipc.automation.logs(id);
        if (!current) return;
        loaded = true;
        setLog({ id, lines: mergeStored(stored, early) });
      })
      .catch((error) => toast.error(errorMessage(error)));

    return () => {
      current = false;
      unlisten?.();
    };
  }, [id]);

  return log.id === id ? log.lines : [];
}

interface StartScriptRequest {
  script: ScriptSummary;
  request: StartRun;
}

/** Approves the script first when it has not been approved, then starts the run. */
export function useStartScript(onStarted: (run: RunInfo) => void) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: async ({ script, request }: StartScriptRequest) => {
      if (!script.approved) {
        await ipc.automation.approve(script.name);
        await queryClient.invalidateQueries({ queryKey: SCRIPTS_KEY });
      }
      return ipc.automation.start(request);
    },
    onSuccess: onStarted,
    onError: (error) => toast.error(errorMessage(error)),
  });
}

export function useStopRun() {
  return useMutation({
    mutationKey: STOP_RUN_KEY,
    mutationFn: ipc.automation.stop,
    onError: (error) => toast.error(errorMessage(error)),
  });
}

/** The ids of the runs whose stop request is still in flight. */
export function useStoppingRunIds(): string[] {
  return useMutationState({
    filters: { mutationKey: STOP_RUN_KEY, status: "pending" },
    select: (mutation) => mutation.state.variables as string,
  });
}

export function useStopAllRuns() {
  return useMutation({
    mutationFn: ipc.automation.stopAll,
    onError: (error) => toast.error(errorMessage(error)),
  });
}

export function useScriptFolderActions() {
  const queryClient = useQueryClient();
  const onError = (error: unknown) => toast.error(errorMessage(error));
  return {
    openFolder: useMutation({ mutationFn: ipc.automation.openFolder, onError }),
    reload: useMutation({
      mutationFn: () => queryClient.invalidateQueries({ queryKey: SCRIPTS_KEY }),
      onError,
    }),
    revealAudit: useMutation({ mutationFn: ipc.automation.revealAudit, onError }),
  };
}
