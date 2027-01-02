'use client';

import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState } from 'react';

import { setZoom as applyZoom } from './api';
import { detectLanguage, type Language, LANGUAGES, loadLanguage, type Translate, translate } from './i18n';

export type { Language };
export type Theme = 'system' | 'light' | 'dark';
export const ZOOMS = [90, 100, 110, 125, 150];

interface Value {
  language: Language;
  theme: Theme;
  setLanguage: (language: Language) => void;
  setTheme: (theme: Theme) => void;
  /** 화면 크기(%) */
  zoom: number;
  setZoom: (zoom: number) => void;
  /** 한국어와 영어 문구를 나란히 적는다 */
  t: Translate;
}

const Context = createContext<Value | null>(null);

export function usePreferences(): Value {
  const value = useContext(Context);
  if (!value) throw new Error('Preferences is missing');
  return value;
}

export function Preferences({ children }: { children: React.ReactNode }) {
  const [language, show] = useState<Language | null>(null);
  // 번역을 다 읽은 뒤에 바꿔 두 언어가 섞여 보이지 않게 한다
  const wanted = useRef<Language | null>(null);
  const setLanguage = useCallback((next: Language) => {
    wanted.current = next;
    loadLanguage(next).then(
      () => wanted.current === next && show(next),
      () => show((now) => now ?? 'en'),
    );
  }, []);
  useEffect(() => {
    const saved = localStorage.getItem('language');
    setLanguage(saved && saved in LANGUAGES ? (saved as Language) : detectLanguage(navigator.languages));
  }, [setLanguage]);
  // 예전 판은 고르지 않아도 'theme' 에 system 을 적었으므로 직접 고른 light 만 따른다
  const [theme, setTheme] = useState<Theme>(() => (localStorage.getItem('appearance') as Theme | null) ?? (localStorage.getItem('theme') === 'light' ? 'light' : 'dark'));

  const [zoom, setZoom] = useState(() => ZOOMS.find((zoom) => String(zoom) === localStorage.getItem('zoom')) ?? 100);
  useEffect(() => {
    localStorage.setItem('zoom', String(zoom));
    applyZoom(zoom / 100).catch(() => {});
  }, [zoom]);

  useEffect(() => {
    if (!language) return;
    localStorage.setItem('language', language);
    document.documentElement.lang = language;
    document.documentElement.dir = language === 'ar' ? 'rtl' : 'ltr';
  }, [language]);

  useEffect(() => {
    localStorage.setItem('appearance', theme);
    const media = matchMedia('(prefers-color-scheme: dark)');
    const apply = () => document.documentElement.classList.toggle('dark', theme === 'dark' || (theme === 'system' && media.matches));
    apply();
    media.addEventListener('change', apply);
    return () => media.removeEventListener('change', apply);
  }, [theme]);

  const t = useCallback<Translate>((ko, en, values) => translate(language ?? 'en', ko, en, values), [language]);
  const value = useMemo(() => language && ({ language, theme, zoom, setLanguage, setTheme, setZoom, t }), [language, theme, zoom, setLanguage, t]);
  if (!value) return null;
  return <Context value={value}>{children}</Context>;
}
