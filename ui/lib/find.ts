import type { Point } from './types';

/** 적은 낱말이 모두 들어 있는 항목의 번호. 빈 검색이면 null */
export function findPoints(points: Point[], text: string, address: (point: Point) => string): number[] | null {
  const words = text.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return null;
  return points.flatMap((point, index) => {
    const all = [point.name, address(point), point.type, point.unit, point.description].filter(Boolean).join('\n').toLowerCase();
    return words.every((word) => all.includes(word)) ? [index] : [];
  });
}
