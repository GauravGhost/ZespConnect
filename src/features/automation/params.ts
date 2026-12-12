import type { ScriptParam } from "@/types";

/** Form state: every field is typed text, except booleans. */
export type ParamValues = Record<string, string | boolean>;

export type ParamArgs = { args: Record<string, unknown> } | { error: string };

const LIST_SEPARATOR = ",";
const WHOLE_NUMBER = /^\d+$/;

export function initialValues(params: ScriptParam[]): ParamValues {
  return Object.fromEntries(params.map((param) => [param.key, initialValue(param)]));
}

function initialValue(param: ScriptParam): string | boolean {
  const { type, default: value } = param;
  if (type === "boolean") return value === true;
  if (Array.isArray(value)) return value.join(", ");
  return value === null || value === undefined ? "" : String(value);
}

/** The values to start a run with, or the first problem found, named by the field's label. */
export function toArgs(params: ScriptParam[], values: ParamValues): ParamArgs {
  const args: Record<string, unknown> = {};
  for (const param of params) {
    const parsed = parseValue(param, values[param.key]);
    if ("error" in parsed) return parsed;
    args[param.key] = parsed.value;
  }
  return { args };
}

type Parsed = { value: unknown } | { error: string };

function parseValue(param: ScriptParam, raw: string | boolean | undefined): Parsed {
  if (param.type === "boolean") return { value: raw === true };
  const text = typeof raw === "string" ? raw : "";
  switch (param.type) {
    case "number":
      return parseNumber(param, text);
    case "point":
      return parsePoint(param, text);
    case "textList":
      return { value: splitList(text) };
    default:
      return { value: text };
  }
}

function parseNumber(param: ScriptParam, text: string): Parsed {
  const trimmed = text.trim();
  const value = Number(trimmed);
  if (trimmed === "" || !Number.isFinite(value)) {
    return { error: `${param.label}: enter a number` };
  }
  if (!Number.isInteger(value)) {
    return { error: `${param.label}: must be a whole number` };
  }
  if (param.min !== null && value < param.min) {
    return { error: `${param.label}: must be at least ${param.min}` };
  }
  if (param.max !== null && value > param.max) {
    return { error: `${param.label}: must be at most ${param.max}` };
  }
  return { value };
}

function parsePoint(param: ScriptParam, text: string): Parsed {
  const parts = text.split(LIST_SEPARATOR).map((part) => part.trim());
  if (parts.length !== 2 || !parts.every((part) => WHOLE_NUMBER.test(part))) {
    return { error: `${param.label}: enter two whole numbers of 0 or more, such as 540, 1200` };
  }
  return { value: parts.map(Number) };
}

function splitList(text: string): string[] {
  return text
    .split(LIST_SEPARATOR)
    .map((item) => item.trim())
    .filter((item) => item !== "");
}
