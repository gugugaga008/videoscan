import { useCallback, useSyncExternalStore } from "react";
import type { Language } from "../types";
import zh from "./zh-CN";
import en from "./en-US";

export type TranslationVars = Record<string, string | number>;
export type LocalMessages = Record<string, { zh: string; en: string }>;
export type Translator = (key: string, vars?: TranslationVars) => string;

let language: Language = "zh-CN";
try {
  if (localStorage.getItem("videoscan.language") === "en-US") language = "en-US";
} catch { /* Local storage may be unavailable in restricted webviews. */ }
const subscribers = new Set<() => void>();
const subscribe = (listener: () => void) => { subscribers.add(listener); return () => { subscribers.delete(listener); }; };
export const getLanguage = (): Language => language;
export function setLanguage(next: Language): void {
  if (language === next) return;
  language = next;
  document.documentElement.lang = next;
  try { localStorage.setItem("videoscan.language", next); } catch { /* Optional startup preference cache. */ }
  subscribers.forEach(listener => listener());
}

function render(key: string, lang: Language, vars?: TranslationVars, messages?: LocalMessages): string {
  const local = messages?.[key];
  const catalog: Record<string, string> = lang === "zh-CN" ? zh : en;
  const template = local ? local[lang === "zh-CN" ? "zh" : "en"] : catalog[key] ?? key;
  return template.replace(/\{(\w+)\}/g, (match, name: string) => vars?.[name] === undefined ? match : String(vars[name]));
}
export const translate: Translator = (key, vars) => render(key, language, vars);
export const t = translate;

// A component may pass its own bilingual dictionary, including Chinese keys.
export function useI18n(messages?: LocalMessages): { t: Translator; language: Language } {
  const current = useSyncExternalStore(subscribe, getLanguage, getLanguage);
  const translator = useCallback<Translator>((key, vars) => render(key, current, vars, messages), [current, messages]);
  return { t: translator, language: current };
}
