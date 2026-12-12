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

/** The log of one run: what the backend kept, then the lines that arrive while it is shown. */
export function useRunLog(id: string | null): RunLogLine[] {
  const [lines, setLines] = useState<RunLogLine[]>([]);

  useBackendEvents(
    (track) => {
      if (!id) return;
      track(
        events.automationRunLog((event) => {
          if (event.payload.id === id) setLines((current) => appendLine(current, event.payload));
        }),
      );
    },
    [id],
  );

  useEffect(() => {
    setLines([]);
    if (!id) return;
    let current = true;
    ipc.automation
      .logs(id)
      .then((stored) => {
        if (current) setLines((live) => mergeStored(stored, live));
      })
      .catch((error) => toast.error(errorMessage(error)));
    return () => {
      current = false;
    };
  }, [id]);

  return lines;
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
