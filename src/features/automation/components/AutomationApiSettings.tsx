import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Bot, Copy } from "lucide-react";
import { toast } from "sonner";

import { FeatureRow, Section } from "@/components/app/FeatureSection";
import { Button } from "@/components/ui/button";
import { Switch } from "@/components/ui/switch";
import { copyText } from "@/features/debugging/copy";
import { errorMessage, ipc } from "@/lib/ipc";
import type { AutomationApiStatus } from "@/types";

const STATUS_KEY = ["automation-api"];

/** Turns the local automation API on, and shows how to connect an AI agent to it over MCP. */
export function AutomationApiSettings() {
  const queryClient = useQueryClient();
  const { data: status } = useQuery({ queryKey: STATUS_KEY, queryFn: ipc.automation.apiStatus });
  const save = useMutation({
    mutationFn: ipc.automation.setApi,
    onSuccess: (next) => queryClient.setQueryData(STATUS_KEY, next),
    onError: (error) => toast.error(errorMessage(error)),
  });

  if (!status) return null;
  const claudeCommand = `claude mcp add zesp-connect -- ${status.mcpCommand}`;

  return (
    <Section title="Automation">
      <FeatureRow
        icon={Bot}
        label="Automation API"
        hint={apiHint(status)}
        busy={save.isPending}
        htmlFor="feature-automation-api"
      >
        <Switch
          id="feature-automation-api"
          checked={status.enabled}
          disabled={save.isPending}
          onCheckedChange={(enabled) => save.mutate(enabled)}
        />
      </FeatureRow>
      {status.enabled ? (
        <div className="space-y-1.5 px-1">
          <p className="text-muted-foreground text-xs">
            Add it to Claude Code, or run the same command over stdio in any MCP client:
          </p>
          <div className="bg-muted/60 flex items-center gap-2 rounded-xl p-2">
            <code className="min-w-0 flex-1 truncate font-mono text-xs" title={claudeCommand}>
              {claudeCommand}
            </code>
            <Button
              variant="ghost"
              size="icon"
              className="size-7 shrink-0"
              aria-label="Copy command"
              onClick={() => copyText(claudeCommand, "Command")}
            >
              <Copy className="size-3.5" />
            </Button>
          </div>
        </div>
      ) : null}
    </Section>
  );
}

function apiHint(status: AutomationApiStatus): string {
  if (status.enabled && status.port)
    return `Listening on 127.0.0.1:${status.port}, local programs only`;
  return "Let AI agents and scripts control your phone";
}
