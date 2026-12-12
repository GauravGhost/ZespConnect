import { Loader2 } from "lucide-react";

import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import type { ScriptPermission, ScriptSummary } from "@/types";

const PERMISSION_MEANINGS: Record<ScriptPermission, string> = {
  input: "Tap, swipe and type on the phone",
  observe: "Read what is on the screen",
  apps: "Open and close apps",
};

const TERMS_NOTICE =
  "Automating some games and dating apps can break their terms, and anti-cheat may detect automated input.";

export function PermissionDialog({
  script,
  showTerms,
  pending,
  onApprove,
  onCancel,
}: {
  script: ScriptSummary | null;
  /** The first start on this computer also shows the terms notice. */
  showTerms: boolean;
  pending: boolean;
  onApprove: () => void;
  onCancel: () => void;
}) {
  return (
    <Dialog open={script !== null} onOpenChange={(open) => !open && !pending && onCancel()}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>{script ? `Run ${script.title}?` : ""}</DialogTitle>
          <DialogDescription>
            {script?.approved ? "This script has these permissions." : "This script asks to:"}
          </DialogDescription>
        </DialogHeader>
        {script ? (
          <ul className="space-y-1.5 text-sm">
            {script.permissions.map((permission) => (
              <li key={permission} className="bg-muted/60 rounded-xl px-3 py-2">
                <span className="font-medium">{permission}</span>
                <span className="text-muted-foreground"> - {PERMISSION_MEANINGS[permission]}</span>
              </li>
            ))}
          </ul>
        ) : null}
        {showTerms ? <p className="text-muted-foreground text-sm">{TERMS_NOTICE}</p> : null}
        <DialogFooter>
          <Button variant="outline" onClick={onCancel} disabled={pending}>
            Cancel
          </Button>
          <Button onClick={onApprove} disabled={pending}>
            {pending ? <Loader2 className="size-4 animate-spin" /> : null}
            {script?.approved ? "Start" : "Approve and start"}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
