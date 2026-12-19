import { useI18n } from "./I18nContext";
import type { Locale } from "./i18n";

// Language names are endonyms and are intentionally not translated.
const OPTIONS: { locale: Locale; label: string; name: string }[] = [
  { locale: "ru", label: "RU", name: "Русский" },
  { locale: "en", label: "EN", name: "English" }
];

export function LanguageSwitch() {
  const { locale, setLocale, t } = useI18n();
  return (
    <div className="lang-switch" role="group" aria-label={t("app.langLabel")}>
      {OPTIONS.map((option) => (
        <button
          key={option.locale}
          type="button"
          className={option.locale === locale ? "lang-option active" : "lang-option"}
          aria-pressed={option.locale === locale}
          title={option.name}
          lang={option.locale}
          onClick={() => setLocale(option.locale)}
        >
          {option.label}
        </button>
      ))}
    </div>
  );
}
