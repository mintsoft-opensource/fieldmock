/** 화면 언어. 한국어와 영어는 코드에 나란히 적고, 나머지는 `locales/<언어>.json` 에서 영어 문구를 키로 찾는다. */
export const LANGUAGES = {
  en: 'English',
  ko: '한국어',
  ja: '日本語',
  'zh-CN': '简体中文',
  'zh-TW': '繁體中文',
  de: 'Deutsch',
  fr: 'Français',
  es: 'Español',
  'pt-BR': 'Português (Brasil)',
  it: 'Italiano',
  nl: 'Nederlands',
  sv: 'Svenska',
  da: 'Dansk',
  pl: 'Polski',
  cs: 'Čeština',
  hu: 'Magyar',
  ro: 'Română',
  ru: 'Русский',
  uk: 'Українська',
  tr: 'Türkçe',
  ar: 'العربية',
  hi: 'हिन्दी',
  vi: 'Tiếng Việt',
  th: 'ไทย',
  id: 'Bahasa Indonesia',
} as const;

export type Language = keyof typeof LANGUAGES;
export type Catalog = Record<string, string>;
export type Translate = (ko: string, en: string, values?: readonly unknown[]) => string;

const loaded = new Map<Language, Catalog>();

/** 화면을 그리기 전에 한 번 읽어 두면 `lookup` 은 기다리지 않는다. */
export async function loadLanguage(language: Language): Promise<void> {
  if (language === 'ko' || language === 'en' || loaded.has(language)) return;
  loaded.set(language, (await import(`./locales/${language}.json`)).default);
}

export const lookup = (key: string, language: Language): string | undefined => loaded.get(language)?.[key];

export const fill = (text: string, values: readonly unknown[] = []) => text.replace(/\{(\d+)\}/g, (_, index: string) => String(values[Number(index)] ?? ''));

export const translate = (language: Language, ko: string, en: string, values?: readonly unknown[]) => fill(language === 'ko' ? ko : (lookup(en, language) ?? en), values);

/** 브라우저가 알려준 언어 가운데 지원하는 첫 언어 */
export function detectLanguage(wanted: readonly string[]): Language {
  const all = Object.keys(LANGUAGES) as Language[];
  for (const tag of wanted) {
    if (/^zh\b/i.test(tag)) return /hant|tw|hk|mo/i.test(tag) ? 'zh-TW' : 'zh-CN';
    const main = tag.toLowerCase().split('-')[0];
    const hit = all.find((language) => language.toLowerCase().split('-')[0] === main);
    if (hit) return hit;
  }
  return 'en';
}
