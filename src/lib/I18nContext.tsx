import { createContext, useCallback, useContext, useMemo, useState } from "react";
import type { ReactNode } from "react";
import { getLocale, intlLocale, setActiveLocale, translate, translatePlural } from "./i18n";
import type { Locale, MessageKey, PluralKey, TranslationParams } from "./i18n";

export type I18nValue = {
  locale: Locale;
  /** BCP 47 tag for Intl APIs, e.g. "ru-RU". */
  intl: string;
  setLocale: (locale: Locale) => void;
  t: (key: MessageKey, params?: TranslationParams) => string;
  tn: (base: PluralKey, count: number, params?: TranslationParams) => string;
};

const I18nContext = createContext<I18nValue | null>(null);

export function I18nProvider({ children }: { children: ReactNode }) {
  const [locale, setLocaleState] = useState<Locale>(getLocale);

  const setLocale = useCallback((next: Locale) => {
    // Update the module-level locale first so t()/tn() used by pure helper
    // modules already return the new language during the re-render below.
    setActiveLocale(next);
    setLocaleState(next);
  }, []);

  const value = useMemo<I18nValue>(
    () => ({
      locale,
      intl: intlLocale(locale),
      setLocale,
      t: (key, params) => translate(locale, key, params),
      tn: (base, count, params) => translatePlural(locale, base, count, params)
    }),
    [locale, setLocale]
  );

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

export function useI18n(): I18nValue {
  const value = useContext(I18nContext);
  if (value === null) {
    throw new Error("useI18n must be used inside <I18nProvider>.");
  }
  return value;
}
