import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";
import type { ScriptParam } from "@/types";
import type { ParamValues } from "../params";

const HINTS: Partial<Record<ScriptParam["type"], string>> = {
  point: "x, y in pixels",
  textList: "Separate items with commas",
};

export function ParamsForm({
  params,
  values,
  onChange,
}: {
  params: ScriptParam[];
  values: ParamValues;
  onChange: (values: ParamValues) => void;
}) {
  if (params.length === 0) {
    return <p className="text-muted-foreground text-sm">This script has no settings.</p>;
  }
  const setValue = (key: string, value: string | boolean) => onChange({ ...values, [key]: value });

  return (
    <div className="space-y-3">
      {params.map((param) => {
        const id = `script-param-${param.key}`;
        const value = values[param.key];
        return param.type === "boolean" ? (
          <div key={param.key} className="flex items-center justify-between gap-3">
            <Label htmlFor={id}>{param.label}</Label>
            <Switch
              id={id}
              checked={value === true}
              onCheckedChange={(on) => setValue(param.key, on)}
            />
          </div>
        ) : (
          <div key={param.key} className="space-y-1.5">
            <Label htmlFor={id}>{param.label}</Label>
            <Input
              id={id}
              value={typeof value === "string" ? value : ""}
              inputMode={param.type === "number" ? "decimal" : undefined}
              onChange={(event) => setValue(param.key, event.target.value)}
            />
            {HINTS[param.type] ? (
              <p className="text-muted-foreground text-xs">{HINTS[param.type]}</p>
            ) : null}
          </div>
        );
      })}
    </div>
  );
}
