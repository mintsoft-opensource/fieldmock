import { NOTATIONS, type Notation, ORDERS, type Order } from './types';

/** 이 컴퓨터에만 남는 설정. 언어와 테마, 화면 크기는 preferences.tsx 에 있다 */
const pick = <T extends string>(key: string, options: readonly T[], fallback: T): T => options.find((option) => option === localStorage.getItem(key)) ?? fallback;

export const readNotation = (): Notation => pick('new:notation', NOTATIONS, 'modicon');
export const readOrder = (): Order => pick('new:order', ORDERS, 'ABCD');
export const readResume = () => localStorage.getItem('resume') === 'on';
export const keepNotation = (value: Notation) => localStorage.setItem('new:notation', value);
export const keepOrder = (value: Order) => localStorage.setItem('new:order', value);
export const keepResume = (on: boolean) => localStorage.setItem('resume', on ? 'on' : 'off');

const running = (workspace: string) => `running:${workspace}`;
export const keepRunning = (workspace: string, ids: string[]) => localStorage.setItem(running(workspace), JSON.stringify(ids));
export function readRunning(workspace: string): string[] {
  try {
    const ids: unknown = JSON.parse(localStorage.getItem(running(workspace)) ?? '[]');
    return Array.isArray(ids) ? ids.filter((id) => typeof id === 'string') : [];
  } catch {
    return [];
  }
}
