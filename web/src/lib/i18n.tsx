import { type ReactNode, createContext, useCallback, useContext, useEffect, useState } from 'react';

export type Locale = 'zh' | 'en';

const STORAGE_KEY = 'vg_panel_locale';

export function resolveInitialLocale(
  saved: string | null | undefined,
  browserLang?: string,
): Locale {
  if (saved === 'en' || saved === 'zh') return saved;
  if (browserLang && !browserLang.toLowerCase().startsWith('zh')) {
    return 'en';
  }
  return 'zh';
}

interface I18nContextValue {
  lang: Locale;
  setLang: (next: Locale) => void;
  toggleLang: () => void;
  /** Inline bilingual selector: returns `en` when English is active, otherwise `zh`. */
  bi: (zh: string, en: string) => string;
}

const I18nContext = createContext<I18nContextValue>({
  lang: 'zh',
  setLang: () => {},
  toggleLang: () => {},
  bi: (zh) => zh,
});

export function I18nProvider({ children }: { children: ReactNode }) {
  const [lang, setLangState] = useState<Locale>(() => {
    try {
      const saved = typeof localStorage !== 'undefined' ? localStorage.getItem(STORAGE_KEY) : null;
      const nav = typeof navigator !== 'undefined' ? navigator.language : undefined;
      return resolveInitialLocale(saved, nav);
    } catch {
      return 'zh';
    }
  });

  useEffect(() => {
    try {
      document.documentElement.lang = lang === 'en' ? 'en' : 'zh-CN';
      document.title =
        lang === 'en'
          ? 'VeloGate Panel — AI Bandwidth Control Plane'
          : 'VeloGate Panel — AI 网关双端省流控制台';
    } catch {
      // ignore non-DOM environments
    }
  }, [lang]);

  const setLang = useCallback((next: Locale) => {
    setLangState(next);
    try {
      localStorage.setItem(STORAGE_KEY, next);
    } catch {
      // ignore storage restrictions
    }
  }, []);

  const toggleLang = useCallback(() => {
    setLang(lang === 'zh' ? 'en' : 'zh');
  }, [lang, setLang]);

  const bi = useCallback((zh: string, en: string) => (lang === 'en' ? en : zh), [lang]);

  return (
    <I18nContext.Provider value={{ lang, setLang, toggleLang, bi }}>
      {children}
    </I18nContext.Provider>
  );
}

export function useI18n(): I18nContextValue {
  return useContext(I18nContext);
}
