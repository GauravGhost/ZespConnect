import { Loader2, Play } from "lucide-react";
import { useState } from "react";
import { toast } from "sonner";

import { Button } from "@/components/ui/button";
import { useAppStore } from "@/app/store";
import type { RunInfo, ScriptSummary } from "@/types";
import { useStartScript } from "../hooks";
import { initialValues, toArgs } from "../params";
import { ParamsForm } from "./ParamsForm";
import { PermissionDialog } from "./PermissionDialog";

/** One script's description, settings and Start button. Mount it with the script's name as key. */
export function ScriptDetail({
  script,
  serial,
  phoneBusy,
  onStarted,
}: {
  script: ScriptSummary;
  /** The selected phone, or `null` when none is ready. */
  serial: string | null;
  phoneBusy: boolean;
  onStarted: (run: RunInfo) => void;
}) {
  const [values, setValues] = useState(() => initialValues(script.params));
  const [confirming, setConfirming] = useState(false);
  const noticeSeen = useAppStore((s) => s.automationNoticeSeen);
  const markNoticeSeen = useAppStore((s) => s.markAutomationNoticeSeen);
  const start = useStartScript((run) => {
    markNoticeSeen();
    setConfirming(false);
    onStarted(run);
  });

  const needsConfirmation = !script.approved || !noticeSeen;
  const blockedReason = startBlockedReason(serial, phoneBusy);

  function startRun() {
    if (!serial) return;
    const parsed = toArgs(script.params, values);
    if ("error" in parsed) {
      toast.error(parsed.error);
      return;
    }
    start.mutate({ script, request: { script: script.name, serial, params: parsed.args } });
  }

  function onStartClick() {
    if (needsConfirmation) setConfirming(true);
    else startRun();
  }

  return (
    <div className="space-y-4">
      <p className="text-muted-foreground text-sm">{script.description}</p>
      <ParamsForm params={script.params} values={values} onChange={setValues} />
      <div className="flex items-center gap-3">
        <Button onClick={onStartClick} disabled={blockedReason !== null || start.isPending}>
          {start.isPending ? <Loader2 className="animate-spin" /> : <Play />}
          Start
        </Button>
        {blockedReason ? (
          <span className="text-muted-foreground text-xs">{blockedReason}</span>
        ) : null}
      </div>
      <PermissionDialog
        script={confirming ? script : null}
        showTerms={!noticeSeen}
        pending={start.isPending}
        onApprove={startRun}
        onCancel={() => setConfirming(false)}
      />
    </div>
  );
}

function startBlockedReason(serial: string | null, phoneBusy: boolean): string | null {
  if (!serial) return "Connect a phone to start a script.";
  if (phoneBusy) return "A script is already running on this phone.";
  return null;
}
