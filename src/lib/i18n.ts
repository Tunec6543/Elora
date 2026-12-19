import { en } from "./messages.en";
import type { MessageKey } from "./messages.en";
import { ru } from "./messages.ru";

export type { MessageKey } from "./messages.en";
export type Locale = "ru" | "en";
export type TranslationParams = Record<string, string | number>;

export const PLURAL_BASES = [
  "count.files",
  "count.folders",
  "count.drivesConnected",
  "count.scans",
  "count.samples",
  "count.recs",
  "count.items",
  "count.copies",
  "count.aliases",
  "count.days"
] as const;

export type PluralKey = (typeof PLURAL_BASES)[number];
type PluralCategory = "one" | "few" | "many" | "other";

const STORAGE_KEY = "elora.locale";
const DEFAULT_LOCALE: Locale = "ru";

const dictionaries: Record<Locale, Record<MessageKey, string>> = { en, ru };

function isLocale(value: unknown): value is Locale {
  return value === "ru" || value === "en";
}

function readStoredLocale(): Locale {
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      const stored = window.localStorage.getItem(STORAGE_KEY);
      if (isLocale(stored)) return stored;
    }
  } catch {
    // Storage can be unavailable in restricted webviews; fall back to the default.
  }
  return DEFAULT_LOCALE;
}

let activeLocale: Locale = readStoredLocale();

export function getLocale(): Locale {
  return activeLocale;
}

export function intlLocale(locale: Locale = activeLocale): string {
  return locale === "ru" ? "ru-RU" : "en-US";
}

export function setActiveLocale(locale: Locale): void {
  activeLocale = locale;
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      window.localStorage.setItem(STORAGE_KEY, locale);
    }
  } catch {
    // Persistence is best-effort; switching still works in memory.
  }
  if (typeof document !== "undefined") {
    document.documentElement.lang = locale;
  }
}

// Apply the initial document language as soon as the module loads.
if (typeof document !== "undefined") {
  document.documentElement.lang = activeLocale;
}

function interpolate(template: string, params?: TranslationParams): string {
  if (!params) return template;
  return template.replace(/\{(\w+)\}/g, (match, name: string) =>
    Object.prototype.hasOwnProperty.call(params, name) ? String(params[name]) : match
  );
}

export function translate(locale: Locale, key: MessageKey, params?: TranslationParams): string {
  const template = dictionaries[locale][key] ?? dictionaries.en[key] ?? key;
  return interpolate(template, params);
}

function pluralCategory(locale: Locale, count: number): PluralCategory {
  if (locale === "ru") {
    const rules = new Intl.PluralRules("ru-RU");
    const category = rules.select(count);
    if (category === "one" || category === "few" || category === "many" || category === "other") {
      return category;
    }
    return "other";
  }
  return count === 1 ? "one" : "other";
}

export function translatePlural(
  locale: Locale,
  base: PluralKey,
  count: number,
  params?: TranslationParams
): string {
  const category = pluralCategory(locale, count);
  const formatted = new Intl.NumberFormat(intlLocale(locale)).format(count);
  const merged: TranslationParams = { ...(params ?? {}), count: formatted };
  const exactKey = `${base}.${category}` as MessageKey;
  const fallbackKey = `${base}.other` as MessageKey;
  const template = dictionaries[locale][exactKey] ?? dictionaries[locale][fallbackKey] ?? exactKey;
  return interpolate(template, merged);
}

// Active-locale convenience helpers for pure formatting/label modules.
export function t(key: MessageKey, params?: TranslationParams): string {
  return translate(activeLocale, key, params);
}

export function tn(base: PluralKey, count: number, params?: TranslationParams): string {
  return translatePlural(activeLocale, base, count, params);
}
