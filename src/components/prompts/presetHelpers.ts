import type { Translator } from "../../i18n";
import type { PromptPreset } from "../../types";

export const BUILTIN_IDS = new Set(["general", "travel_vlog", "screen_tutorial"]);
const presetKeys: Record<string, string> = { general: "general", travel_vlog: "travel", screen_tutorial: "screen" };
export function presetLabel(preset: PromptPreset, t: Translator): string {
  const key = presetKeys[preset.id];
  return key ? t(`prompts.${key}`) : preset.name;
}
export function presetDescription(preset: PromptPreset, t: Translator): string {
  const key = presetKeys[preset.id];
  return key ? t(`prompts.${key}Desc`) : preset.description;
}
export const PROMPT_KEYS = ["overviewSystemPrompt", "overviewUserPrompt", "detailSystemPrompt", "detailUserPrompt", "mergeSystemPrompt", "mergeUserPrompt"] as const;
export function isPromptPreset(value: unknown): value is PromptPreset {
  if (!value || typeof value !== "object") return false;
  const object = value as Record<string, unknown>;
  return typeof object.name === "string" && object.name.trim().length > 0 && PROMPT_KEYS.every(key => typeof object[key] === "string");
}
