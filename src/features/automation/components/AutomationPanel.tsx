import { Bot, Loader2, OctagonX } from "lucide-react";
import { useState } from "react";

import { killSwitchLabel } from "@/app/navigation";
import { EmptyState } from "@/components/app/EmptyState";
import { Section } from "@/components/app/FeatureSection";
import { Button } from "@/components/ui/button";
import { useActiveDevice } from "@/hooks/useDevices";
import { IS_MAC } from "@/lib/platform";
import type { RunInfo } from "@/types";
import {
  useRunLog,
  useRuns,
  useScriptFolderActions,
  useScripts,
  useStopAllRuns,
  useStoppingRunIds,
  useStopRun,
} from "../hooks";
import { isActive } from "../runs";
import { RunLog } from "./RunLog";
import { ActiveRunCard, AuditButton, RecentRuns } from "./RunPanel";
import { ScriptDetail } from "./ScriptDetail";
import { ScriptList } from "./ScriptList";

export function AutomationPanel() {
  const { device } = useActiveDevice();
  const serial = device?.state === "device" ? device.serial : null;
  const { data: scripts, isLoading } = useScripts();
  const { data: runs } = useRuns();
  const folder = useScriptFolderActions();
  const stopRun = useStopRun();
  const stoppingIds = useStoppingRunIds();
  const stopAll = useStopAllRuns();

  const [selectedName, setSelectedName] = useState<string | null>(null);
  const [viewedRunId, setViewedRunId] = useState<string | null>(null);

  const script = scripts?.find((item) => item.name === selectedName) ?? scripts?.[0] ?? null;
  const scriptRuns = runs.filter((run) => run.script === script?.name);
  const activeOnPhone = runs.find((run) => run.serial === serial && isActive(run)) ?? null;
  const viewedRun = pickViewedRun(scriptRuns, viewedRunId, activeOnPhone);
  const lines = useRunLog(viewedRun?.id ?? null);
  const activeRuns = runs.filter(isActive);

  if (isLoading || !scripts) {
    return (
      <div className="flex h-full items-center justify-center p-6">
        <EmptyState icon={Loader2} title="Loading scripts…" />
      </div>
    );
  }

  return (
    <div className="grid h-full min-h-0 grid-cols-[18rem_minmax(0,1fr)]">
      <div className="min-h-0 border-r">
        <ScriptList
          scripts={scripts}
          selectedName={script?.name ?? null}
          onSelect={(name) => {
            setSelectedName(name);
            setViewedRunId(null);
          }}
          onOpenFolder={() => folder.openFolder.mutate()}
          onReload={() => folder.reload.mutate()}
        />
      </div>
      <div className="min-h-0 space-y-4 overflow-y-auto p-4">
        {activeRuns.length > 0 ? (
          <Section
            title="Running"
            action={
              <Button variant="destructive" size="sm" onClick={() => stopAll.mutate()}>
                <OctagonX />
                Stop all ({killSwitchLabel(IS_MAC)})
              </Button>
            }
          >
            {activeRuns.map((run) => (
              <ActiveRunCard
                key={run.id}
                run={run}
                stopping={stoppingIds.includes(run.id)}
                onStop={() => stopRun.mutate(run.id)}
              />
            ))}
          </Section>
        ) : null}
        {script && !script.error ? (
          <>
            <Section title={script.title}>
              <ScriptDetail
                key={`${script.name}:${JSON.stringify(script.params)}`}
                script={script}
                serial={serial}
                phoneBusy={activeOnPhone !== null}
                onStarted={(run) => setViewedRunId(run.id)}
              />
            </Section>
            <Section
              title="Log"
              action={
                <AuditButton
                  onClick={
                    viewedRun
                      ? () =>
                          folder.revealAudit.mutate({ name: script.name, serial: viewedRun.serial })
                      : null
                  }
                />
              }
            >
              <RunLog key={viewedRun?.id} lines={lines} />
              <RecentRuns
                runs={scriptRuns}
                viewedId={viewedRun?.id ?? null}
                onView={setViewedRunId}
              />
            </Section>
          </>
        ) : (
          <EmptyState
            icon={Bot}
            title={script ? "This script cannot run" : "No scripts yet"}
            description={script?.error ?? "Open the scripts folder to add a script package."}
          />
        )}
      </div>
    </div>
  );
}

/** The run whose log is shown: the one picked, else the active one, else the latest. */
function pickViewedRun(
  scriptRuns: RunInfo[],
  viewedId: string | null,
  activeOnPhone: RunInfo | null,
): RunInfo | null {
  const picked = scriptRuns.find((run) => run.id === viewedId);
  if (picked) return picked;
  if (activeOnPhone && scriptRuns.some((run) => run.id === activeOnPhone.id)) return activeOnPhone;
  return scriptRuns[0] ?? null;
}
