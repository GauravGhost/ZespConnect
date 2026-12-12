import { FolderOpen, RefreshCw } from "lucide-react";

import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";
import type { ScriptSummary } from "@/types";

export function ScriptList({
  scripts,
  selectedName,
  onSelect,
  onOpenFolder,
  onReload,
}: {
  scripts: ScriptSummary[];
  selectedName: string | null;
  onSelect: (name: string) => void;
  onOpenFolder: () => void;
  onReload: () => void;
}) {
  return (
    <div className="flex h-full min-h-0 flex-col">
      <ul className="min-h-0 flex-1 space-y-1.5 overflow-y-auto p-3">
        {scripts.map((script) => (
          <li key={script.name}>
            <ScriptItem
              script={script}
              selected={script.name === selectedName}
              onSelect={() => onSelect(script.name)}
            />
          </li>
        ))}
      </ul>
      <div className="flex shrink-0 gap-2 border-t p-3">
        <Button variant="outline" size="sm" className="flex-1" onClick={onOpenFolder}>
          <FolderOpen />
          Open scripts folder
        </Button>
        <Button variant="outline" size="sm" onClick={onReload}>
          <RefreshCw />
          Reload
        </Button>
      </div>
    </div>
  );
}

function ScriptItem({
  script,
  selected,
  onSelect,
}: {
  script: ScriptSummary;
  selected: boolean;
  onSelect: () => void;
}) {
  return (
    <button
      type="button"
      aria-pressed={selected}
      onClick={onSelect}
      className={cn(
        "w-full space-y-1.5 rounded-[1.25rem] border p-3 text-left transition-colors",
        selected
          ? "border-primary/40 bg-primary-container/40"
          : "hover:bg-muted/60 border-transparent",
      )}
    >
      <span className="flex items-center gap-2">
        <span className="min-w-0 flex-1 truncate text-sm font-medium">{script.title}</span>
        {script.builtin ? <Badge variant="secondary">Built-in</Badge> : null}
      </span>
      {script.error ? (
        <span className="text-destructive block text-xs break-words">{script.error}</span>
      ) : (
        <>
          <span className="text-muted-foreground block text-xs">{script.description}</span>
          <span className="flex flex-wrap gap-1">
            {script.permissions.map((permission) => (
              <Badge key={permission} variant="outline">
                {permission}
              </Badge>
            ))}
          </span>
        </>
      )}
    </button>
  );
}
