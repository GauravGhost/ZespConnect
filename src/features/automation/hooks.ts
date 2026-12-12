import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { toast } from "sonner";

import { useBackendEvents } from "@/hooks/useBackendEvents";
import { events } from "@/lib/events";
import { errorMessage, ipc } from "@/lib/ipc";
import type { RunInfo, RunLogLine, ScriptSummary, StartRun } from "@/types";

const SCRIPTS_KEY = ["automation-scripts"];
const RUNS_KEY = ["automation-runs"];
const MAX_LOG_LINES = 2000;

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
          upsertRun(runs, event.payload),
        );
      }),
    );
  }, []);

  return { ...query, data: sortNewestFirst(query.data ?? []) };
}

function upsertRun(runs: RunInfo[], changed: RunInfo): RunInfo[] {
  const exists = runs.some((run) => run.id === changed.id);
  return exists ? runs.map((run) => (run.id === changed.id ? changed : run)) : [...runs, changed];
}

function sortNewestFirst(runs: RunInfo[]): RunInfo[] {
  return [...runs].sort((a, b) => b.startedAt - a.startedAt);
}

/**
 * The log of one run: what the backend kept, then the lines that arrive while it is shown.
 * The listener is registered before the stored log is read, and lines that arrive meanwhile
 * are held back and merged in, so none falls in the gap.
 */
export function useRunLog(id: string | null): RunLogLine[] {
  const [log, setLog] = useState<{ id: string | null; lines: RunLogLine[] }>({ id, lines: [] });

  useEffect(() => {
    if (!id) return;
    let current = true;
    let loaded = false;
    const early: RunLogLine[] = [];
    let unlisten: (() => void) | undefined;

    const onLine = (line: RunLogLine) => {
      if (!current || line.id !== id) return;
      if (loaded) setLog((log) => ({ id, lines: appendLine(log.lines, line) }));
      else early.push(line);
    };

    events
      .automationRunLog((event) => onLine(event.payload))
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

function appendLine(lines: RunLogLine[], line: RunLogLine): RunLogLine[] {
  return [...lines, line].slice(-MAX_LOG_LINES);
}

/** Lines that arrived before the stored log did may already be in it. */
function mergeStored(stored: RunLogLine[], live: RunLogLine[]): RunLogLine[] {
  const known = new Set(stored.map(lineKey));
  const fresh = live.filter((line) => !known.has(lineKey(line)));
  return [...stored, ...fresh].slice(-MAX_LOG_LINES);
}

function lineKey(line: RunLogLine): string {
  return `${line.at}|${line.text}`;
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
    mutationFn: ipc.automation.stop,
    onError: (error) => toast.error(errorMessage(error)),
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
