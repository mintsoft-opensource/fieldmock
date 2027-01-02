import { parseAddress } from './address';
import { AREAS, type BaseMap, type DataType, type Notation, type Point, type Scalar, TYPES } from './types';

export function words(point: Point): number {
  switch (point.type) {
    case 'int32':
    case 'uint32':
    case 'float32':
      return 2;
    case 'int64':
    case 'uint64':
    case 'float64':
      return 4;
    case 'string':
      return Math.max(1, Math.ceil((point.length ?? 2) / 2));
    default:
      return 1;
  }
}

export const isBitArea = (point: Point) => point.area === 'coil' || point.area === 'discrete';
export const isMultiWord = (type: DataType) => /(32|64)$/.test(type);
export const isNumeric = (type: DataType) => type !== 'bool' && type !== 'string';

/** 타입이나 영역이 바뀌어 더는 맞지 않는 설정을 정리한다. */
export function tidyPoint(point: Point): Point {
  const next = { ...point };
  if (isBitArea(next)) next.type = 'bool';
  if (next.order && (next.type === 'bool' || (next.order.length === 4) !== isMultiWord(next.type))) delete next.order;
  if (next.type !== 'int8' && next.type !== 'uint8') delete next.byte;
  if (next.type === 'string') next.length ??= 16;
  else delete next.length;
  if (!isNumeric(next.type)) {
    delete next.scale;
    delete next.offset;
  }
  if (next.type !== 'uint16') delete next.bits;
  if (next.source && next.type === 'string' && next.source.kind !== 'fixed') delete next.source;
  return next;
}

/** 화면에 적은 값을 맵에 저장할 고정값으로 바꾼다. 읽을 수 없으면 글자 그대로 둔다. */
export function fixedValue(type: DataType, text: string): Scalar {
  if (type === 'bool') return /^(true|on|1)$/i.test(text.trim()) ? true : /^(false|off|0)$/i.test(text.trim()) ? false : text;
  if (type === 'string' || !text.trim() || Number.isNaN(Number(text))) return text;
  return Number.isSafeInteger(Number(text)) || /[.e]/i.test(text) ? Number(text) : text;
}

export function uniqueName(points: Point[], base: string): string {
  const taken = new Set(points.map((point) => point.name));
  if (!taken.has(base)) return base;
  for (let number = 2; ; number++) if (!taken.has(`${base}_${number}`)) return `${base}_${number}`;
}

/** from 부터 size 칸이 모두 비어 있는 첫 주소. 뒤에 자리가 없으면 처음부터 찾는다 */
function freeAddress(points: Point[], area: Point['area'], from: number, size: number): number {
  const used = points.filter((point) => point.area === area).toSorted((a, b) => a.address - b.address);
  const search = (start: number) => {
    for (const point of used) if (point.address < start + size && start < point.address + words(point)) start = point.address + words(point);
    return start + size <= 65536 ? start : null;
  };
  return search(from) ?? search(0) ?? Math.min(65535, from);
}

/** 고른 항목 뒤의 빈 주소에 같은 타입의 새 항목을 만든다. */
export function nextPoint(points: Point[], after?: Point, modbus = true, example = ''): Point {
  const last = after ?? points.at(-1);
  // 다른 체계의 주소는 다음 자리를 알 수 없어 비워 두고 입력받는다. 첫 항목은 주소 예로 시작한다
  if (!modbus) return tidyPoint({ name: uniqueName(points, 'point'), at: last ? '' : example, type: last?.type ?? 'uint16', access: last?.access ?? 'rw' } as Point);
  if (!last) return { name: 'point', area: 'holding', address: 0, type: 'uint16', access: 'rw' };
  return tidyPoint({
    name: uniqueName(points, 'point'),
    area: last.area,
    address: freeAddress(points, last.area, last.address + words(last), words(last)),
    type: last.type,
    length: last.length,
    access: last.access ?? 'rw',
  });
}

/** 스프레드시트에서 복사한 행(주소, 이름, 타입, 배율, 단위)을 항목으로 바꾼다. */
export function parsePaste(text: string, notation: Notation, existing: Point[], modbus = true): { points: Point[]; skipped: number } {
  const points: Point[] = [];
  let skipped = 0;
  for (const line of text.split(/\r?\n/)) {
    if (!line.trim()) continue;
    const [address = '', name = '', type = '', scale = '', unit = ''] = line.split('\t').map((cell) => cell.trim());
    const parsed = modbus ? parseAddress(address, notation) : address ? { at: address } : null;
    const kind = TYPES.find((candidate) => candidate === type.toLowerCase()) ?? (type ? undefined : 'uint16');
    const factor = scale ? Number(scale) : 1;
    if (!parsed || !kind || !Number.isFinite(factor) || factor === 0) {
      skipped++;
      continue;
    }
    const point: Point = {
      name: uniqueName([...existing, ...points], name || ('at' in parsed ? parsed.at : `p${parsed.address}`)),
      ...('at' in parsed ? { at: parsed.at } : { area: parsed.area ?? 'holding', address: parsed.address }),
      type: kind,
      access: 'rw',
    } as Point;
    if (factor !== 1) point.scale = factor;
    if (unit) point.unit = unit;
    points.push(tidyPoint(point));
  }
  return { points, skipped };
}

export const sortPoints = (points: Point[]) =>
  [...points].sort((a, b) => (a.at !== undefined || b.at !== undefined ? (a.at ?? '').localeCompare(b.at ?? '', 'en', { numeric: true }) : 0) || AREAS.indexOf(b.area) - AREAS.indexOf(a.area) || a.address - b.address);

export function slug(name: string, taken: (id: string) => boolean, fallback = 'map'): string {
  const base =
    name
      .toLowerCase()
      .replace(/[^a-z0-9]+/g, '-')
      .replace(/^-+|-+$/g, '')
      .slice(0, 50) || fallback;
  if (!taken(base)) return base;
  for (let number = 2; ; number++) if (!taken(`${base}-${number}`)) return `${base}-${number}`;
}

export interface Draft {
  map: BaseMap;
  /** 편집을 시작한 저장본의 버전 */
  rev: string;
  saved: BaseMap;
  past: BaseMap[];
  future: BaseMap[];
  /** 파일에서 새로 읽을 때마다 달라진다 */
  opened?: number;
}

const HISTORY = 100;

let opened = Date.now();

export const startDraft = (map: BaseMap, rev: string): Draft => ({ map, rev, saved: map, past: [], future: [], opened: ++opened });
export const isDirty = (draft: Draft) => JSON.stringify(draft.map) !== JSON.stringify(draft.saved);
export const change = (draft: Draft, map: BaseMap): Draft =>
  JSON.stringify(map) === JSON.stringify(draft.map) ? draft : { ...draft, map, past: [...draft.past, draft.map].slice(-HISTORY), future: [] };

export function undo(draft: Draft): Draft {
  const previous = draft.past.at(-1);
  return previous ? { ...draft, map: previous, past: draft.past.slice(0, -1), future: [draft.map, ...draft.future] } : draft;
}

export function redo(draft: Draft): Draft {
  const [next, ...future] = draft.future;
  return next ? { ...draft, map: next, past: [...draft.past, draft.map], future } : draft;
}

/** "0, 1, -1, 100" 같은 입력을 숫자 목록으로 바꾼다. 잘못된 값이 있으면 null. */
export function parseNumbers(text: string, integer: boolean): number[] | null {
  const parts = text.split(/[\s,]+/).filter(Boolean);
  const numbers = parts.map(Number);
  if (numbers.some((value) => !Number.isFinite(value) || (integer && !Number.isInteger(value)))) return null;
  return [...new Set(numbers)];
}
