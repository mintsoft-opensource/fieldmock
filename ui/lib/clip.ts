import type { Point } from './types';

/** 앱 안에서 복사한 항목. 타입과 배율까지 붙여넣기 위해 클립보드의 글자와 함께 기억한다. */
export interface Clip {
  text: string;
  /** value 는 복사할 때의 값. 값이 하나로 정해지지 않으면 null 이다 */
  items: { point: Point; value: string | null }[];
}

let last: Clip | null = null;

export const remember = (clip: Clip) => {
  last = clip;
};

/** 그 뒤에 다른 곳에서 복사했으면 글자가 달라져 쓰지 않는다 */
export const recall = (text: string): Clip | null => (last?.items.length && last.text === text.replace(/\r\n/g, '\n') ? last : null);

export const copyText = async (clip: Clip) => {
  remember(clip);
  // 클립보드를 쓸 수 없어도 앱 안에서는 붙여넣을 수 있다
  await navigator.clipboard.writeText(clip.text).catch(() => {});
};

/** 메뉴로 붙여넣을 글자. 웹뷰가 클립보드를 막으면 앱에서 마지막으로 복사한 것을 쓴다. */
export const pasteText = async (): Promise<string | null> => {
  try {
    return await navigator.clipboard.readText();
  } catch {
    return last?.text ?? null;
  }
};

/** 오른쪽에서 쓰는 문장 안에서도 뒤집히지 않게 방향을 묶는다 */
export const shortcut = (key: string) => `\u2066${navigator.userAgent.includes('Mac') ? '⌘' : 'Ctrl+'}${key}\u2069`;
/** 문구 속의 `Ctrl/⌘+` 를 이 컴퓨터의 키로 바꾼다 */
export const withKeys = (text: string) => text.replace(/Ctrl\/⌘\+(\w+(?:\+\w+)*)/g, (_, key: string) => shortcut(key));
