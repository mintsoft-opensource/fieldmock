'use client';

import { createContext, useCallback, useContext, useEffect, useMemo, useState } from 'react';

export type Language = 'ko' | 'en';
export type Theme = 'system' | 'light' | 'dark';

interface Value {
  language: Language;
  theme: Theme;
  setLanguage: (language: Language) => void;
  setTheme: (theme: Theme) => void;
  /** 한국어와 영어 문구를 나란히 적는다 */
  t: (ko: string, en: string) => string;
}

const Context = createContext<Value | null>(null);

export function usePreferences(): Value {
  const value = useContext(Context);
  if (!value) throw new Error('Preferences is missing');
  return value;
}

export function Preferences({ children }: { children: React.ReactNode }) {
  const [language, setLanguage] = useState<Language>(
    () => (localStorage.getItem('language') as Language | null) ?? (navigator.language.startsWith('ko') ? 'ko' : 'en'),
  );
  const [theme, setTheme] = useState<Theme>(() => (localStorage.getItem('theme') as Theme | null) ?? 'system');

  useEffect(() => {
    localStorage.setItem('language', language);
    document.documentElement.lang = language;
  }, [language]);

  useEffect(() => {
    localStorage.setItem('theme', theme);
    const media = matchMedia('(prefers-color-scheme: dark)');
    const apply = () => document.documentElement.classList.toggle('dark', theme === 'dark' || (theme === 'system' && media.matches));
    apply();
    media.addEventListener('change', apply);
    return () => media.removeEventListener('change', apply);
  }, [theme]);

  const t = useCallback((ko: string, en: string) => (language === 'ko' ? ko : en), [language]);
  const value = useMemo(() => ({ language, theme, setLanguage, setTheme, t }), [language, theme, t]);
  return <Context value={value}>{children}</Context>;
}
