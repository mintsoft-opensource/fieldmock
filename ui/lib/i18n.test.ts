import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import ts from 'typescript';
import { describe, expect, it } from 'vitest';
import { detectLanguage, LANGUAGES, type Language, loadLanguage } from './i18n';
import { ERRORS, explain, ISSUES } from './messages';
import { ADDRESSES, GROUPS, NOTES, TERMS } from './protocol-text';

const root = join(__dirname, '..');

/** 번역 파일에 있어야 하는 키와, 한국어 문구에 쓰인 자리표시 */
function wanted(): Map<string, string> {
  const out = new Map<string, string>();
  for (const file of readdirSync(join(root, 'components')).filter((file) => file.endsWith('.tsx'))) {
    const source = ts.createSourceFile(file, readFileSync(join(root, 'components', file), 'utf8'), ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
    const visit = (node: ts.Node) => {
      if (ts.isCallExpression(node) && node.expression.getText() === 't') {
        const [ko, en] = node.arguments;
        if (ko && en && ts.isStringLiteralLike(ko) && ts.isStringLiteralLike(en)) out.set(en.text, ko.text);
        // 값은 `${}` 가 아니라 {0} 으로 넣어야 번역을 찾을 수 있다
        else if (ko && en && (ts.isTemplateExpression(ko) || ts.isTemplateExpression(en))) throw new Error(`${file}: ${node.getText()}`);
      }
      ts.forEachChild(node, visit);
    };
    visit(source);
  }
  out.delete('');
  for (const { ko, en } of GROUPS) out.set(en, ko);
  for (const [key, ko] of Object.entries(TERMS)) out.set(key, ko);
  for (const [key, ko] of Object.entries(NOTES)) out.set(`note:${key}`, ko);
  for (const [key, ko] of Object.entries(ADDRESSES)) out.set(`address:${key}`, ko);
  for (const [key, ko] of Object.entries(ISSUES)) out.set(`issue:${key}`, ko);
  for (const [pattern, ko] of ERRORS) out.set(`error:${pattern.source}`, ko);
  return out;
}

const marks = (text: string, error: boolean) => [...new Set(text.match(error ? /\$\d/g : /\{\d\}/g) ?? [])].sort().join();

describe('languages', () => {
  const keys = wanted();
  const others = (Object.keys(LANGUAGES) as Language[]).filter((language) => language !== 'ko' && language !== 'en');

  it('offers 25 languages', () => expect(others.length + 2).toBe(25));

  it.each(others)('%s translates everything', (language) => {
    const catalog = JSON.parse(readFileSync(join(root, 'lib/locales', `${language}.json`), 'utf8')) as Record<string, string>;
    expect([...keys.keys()].filter((key) => !catalog[key]?.trim())).toEqual([]);
    expect(Object.keys(catalog).filter((key) => !keys.has(key))).toEqual([]);
    expect([...keys].filter(([key, ko]) => marks(ko, key.startsWith('error:')) !== marks(catalog[key]!, key.startsWith('error:'))).map(([key]) => key)).toEqual([]);
  });

  it('explains engine errors in the chosen language', async () => {
    await loadLanguage('de');
    const text = explain('port 5020 is already in use by another program', 'de');
    expect(text).toContain('5020');
    expect(text).not.toContain('already');
  });

  it('follows the languages of the system', () => {
    expect(detectLanguage(['zh-Hant-HK'])).toBe('zh-TW');
    expect(detectLanguage(['zh-CN'])).toBe('zh-CN');
    expect(detectLanguage(['pt-PT', 'en'])).toBe('pt-BR');
    expect(detectLanguage(['fi', 'sv-SE'])).toBe('sv');
    expect(detectLanguage(['fi'])).toBe('en');
  });
});
