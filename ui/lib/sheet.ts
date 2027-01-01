import { countOf } from './connect';
import { fixedValue, isNumeric, tidyPoint, uniqueName } from './edit';
import type { Area, BaseMap, DataType, Point } from './types';

export const SPACE = 65536;

/** 한 주소에 놓인 항목. 8비트 항목 둘은 한 주소를 나눠 쓴다. */
export interface Slot {
  index: number;
  /** 항목의 몇 번째 레지스터인지 */
  offset: number;
  count: number;
}

export function slotsOf(points: Point[], area: Area): Map<number, Slot[]> {
  const slots = new Map<number, Slot[]>();
  points.forEach((point, index) => {
    if (point.area !== area) return;
    const count = countOf(point);
    for (let offset = 0; offset < count; offset++) {
      const address = point.address + offset;
      slots.set(address, [...(slots.get(address) ?? []), { index, offset, count }]);
    }
  });
  return slots;
}

/** 엑셀의 Ctrl+방향키처럼 다음에 값이 있는 칸으로 간다 */
export function jump(slots: Map<number, Slot[]>, from: number, step: number, end: number): number {
  for (let at = from + step; at >= 0 && at < SPACE; at += step) if (slots.get(at)?.[0]?.offset === 0) return at;
  return end;
}

/** 빈 칸에 적은 값을 담을 수 있는 항목. 숫자가 아니면 null 이다. */
export function pointFor(points: Point[], area: Area, address: number, text: string, wanted?: DataType): Point | null {
  const name = uniqueName(points, `p${address}`);
  if (area === 'coil' || area === 'discrete') {
    const value = fixedValue('bool', text);
    return typeof value === 'boolean' ? { name, area, address, type: 'bool', access: area === 'coil' ? 'rw' : 'r', source: { kind: 'fixed', value } } : null;
  }
  if (wanted) {
    const point = tidyPoint({ name, area, address, type: wanted, access: area === 'holding' ? 'rw' : 'r' });
    return withValue(point, text);
  }
  const value = Number(text);
  if (!text.trim() || !Number.isFinite(value)) return null;
  const type = !Number.isInteger(value) ? 'float32' : value > 2 ** 64 || value < -(2 ** 63) ? 'float64' : value > 4294967295 ? 'uint64' : value < -2147483648 ? 'int64' : value > 65535 ? 'uint32' : value < -32768 ? 'int32' : value < 0 ? 'int16' : 'uint16';
  return tidyPoint({ name, area, address, type, access: area === 'holding' ? 'rw' : 'r', source: { kind: 'fixed', value: fixedValue(type, text) } });
}

/** 서버를 켜지 않은 맵에서 항목의 값을 바꾼다. 비우면 값을 없애고, 담을 수 없으면 null 이다. */
export function withValue(point: Point, text: string): Point | null {
  if (!text.trim()) {
    const { source: _, ...rest } = point;
    return rest;
  }
  const value = fixedValue(point.type, text);
  if (point.type === 'bool' ? typeof value !== 'boolean' : isNumeric(point.type) && !Number.isFinite(Number(text))) return null;
  return { ...point, source: { kind: 'fixed', value } };
}

const LIMITS: Partial<Record<DataType, [number, number]>> = {
  int8: [-128, 127],
  uint8: [0, 255],
  int16: [-32768, 32767],
  uint16: [0, 65535],
  int32: [-2147483648, 2147483647],
  uint32: [0, 4294967295],
  int64: [-(2 ** 63), 2 ** 63],
  uint64: [0, 2 ** 64],
};

/** 값을 담을 수 있는 가장 작은 타입. 지금 타입으로 되거나 숫자가 아니면 그대로다. */
export function typeFor({ type, scale = 1, offset = 0 }: Point, text: string): DataType {
  const limits = LIMITS[type];
  const value = Number(text);
  if (!limits || !text.trim() || !Number.isFinite(value)) return type;
  const raw = Math.round((value - offset) / scale);
  const holds = ([low, high]: [number, number]) => raw >= low && raw <= high;
  // 배율이 있으면 끝자리를 반올림해 담는다
  if (scale === 1 && !Number.isInteger(value - offset)) return 'float32';
  if (holds(limits)) return type;
  const wider: DataType[] = raw < 0 || !type.startsWith('u') ? ['int16', 'int32', 'int64'] : ['uint16', 'uint32', 'uint64'];
  return wider.find((type) => holds(LIMITS[type]!)) ?? 'float64';
}

/** 타입이 커지면 겹치게 되는 다음 항목 */
export function blocker(points: Point[], point: Point, type: DataType): Point | undefined {
  const end = point.address + countOf(tidyPoint({ ...point, type }));
  return points.find((other) => other !== point && other.name !== point.name && other.area === point.area && other.address < end && other.address + countOf(other) > point.address);
}

/** 고른 칸들을 이 타입의 항목으로 채운다. 이미 있는 항목은 타입만 바꾸고, 가려지는 항목은 뺀다. */
export function retype(points: Point[], area: Area, runs: number[][], type: DataType): { points: Point[]; blocked?: { address: number; by: Point } } {
  let next = points;
  for (const run of runs) {
    const end = run.at(-1)! + 1;
    for (let address = slotsOf(next, area).get(run[0]!)?.[0]?.offset ? run[0]! - slotsOf(next, area).get(run[0]!)![0]!.offset : run[0]!; address < end; ) {
      const old = next.find((point) => point.area === area && point.address === address);
      const made = tidyPoint(old ? { ...old, type } : { name: uniqueName(next, `p${address}`), area, address, type, access: area === 'holding' ? 'rw' : 'r' });
      const after = address + countOf(made);
      // 남은 칸에 다 들어가지 않으면 첫 항목만 칸 밖으로 넘친다
      if (after > end && address > run[0]!) break;
      const by = next.find((point) => point !== old && point.area === area && point.address < after && point.address >= Math.max(address, end));
      if (by) return { points, blocked: { address, by } };
      const kept = next.filter((point) => point === old || point.area !== area || point.address >= after || point.address + countOf(point) <= address);
      next = old ? kept.map((point) => (point === old ? made : point)) : [...kept, made];
      address = after;
    }
  }
  return { points: next };
}

/** 여러 칸을 고르고 값을 적었을 때 그 폭을 채우는 타입 */
export function typeForWidth(width: number, text: string): DataType | undefined {
  const value = Number(text);
  if (width < 2 || !text.trim() || !Number.isFinite(value)) return undefined;
  const kind = !Number.isInteger(value) ? 'float' : value < 0 ? 'int' : 'uint';
  const narrow = `${kind}32` as DataType;
  if (width >= 4) return `${kind}64` as DataType;
  return kind === 'float' ? narrow : typeFor({ type: narrow } as Point, text);
}

/** 이 타입으로 채우면 몇 개가 되는지 */
export const countIn = (runs: number[][], type: DataType) => runs.reduce((sum, run) => sum + Math.floor(run.length / countOf({ type } as Point)), 0);

/** 항목을 고른 칸들의 빈자리에 복사한다. 이미 쓰는 칸은 그대로 둔다. */
export function fillWith(points: Point[], area: Area, runs: number[][], from: Point): Point[] {
  const next = [...points];
  const width = countOf(from);
  const taken = slotsOf(points, area);
  for (const run of runs) {
    for (let address = run[0]!; address <= run.at(-1)! && address + width <= SPACE; ) {
      const busy = Array.from({ length: width }, (_, at) => taken.get(address + at)?.[0]).findLastIndex(Boolean);
      if (busy >= 0) {
        address += busy + 1;
        continue;
      }
      next.push({ ...from, name: uniqueName(next, `p${address}`), area, address });
      address += width;
    }
  }
  return next;
}

/** 기기가 이 항목을 저장된 맵과 같은 모양으로 읽고 있는지 */
export function applied(map: BaseMap, saved: BaseMap | undefined, point: Point): boolean {
  if (!saved || saved === map) return true;
  const shape = ({ order, order16 }: BaseMap, { type, area, address, length, scale = 1, offset = 0, byte, ...rest }: Point) => [type, area, address, length, scale, offset, byte, rest.order ?? (type.includes('16') ? order16 : order)].join();
  const before = saved.points.find(({ name }) => name === point.name);
  return !!before && shape(saved, before) === shape(map, point);
}

/** 복사한 표를 주소별 값으로 편다. 빈 칸은 건너뛴다. */
export function spread(text: string, start: number, columns: number): [number, string][] {
  const out: [number, string][] = [];
  text
    .replace(/\r?\n$/, '')
    .split(/\r?\n/)
    .forEach((line, row) =>
      line.split('\t').forEach((cell, column) => {
        const address = start + row * columns + column;
        if (cell.trim() && (start % columns) + column < columns && address < SPACE) out.push([address, cell.trim()]);
      }),
    );
  return out;
}

const overlaps = (a: Point, b: Point) =>
  a.area === b.area && a.address < b.address + countOf(b) && b.address < a.address + countOf(a) && !(/int8$/.test(a.type) && /int8$/.test(b.type) && (a.byte ?? 'low') !== (b.byte ?? 'low'));

/** 주소로 지은 이름은 새 주소로 다시 짓고, 나머지는 번호를 붙인다 */
const renamed = (points: Point[], point: Point, address: number) => {
  if (point.name === `p${point.address}`) return uniqueName(points, `p${address}`);
  const plain = point.name.replace(/_\d+$/, '');
  return uniqueName(points, points.some(({ name }) => name === plain) ? plain : point.name);
};

/** 이 주소부터 놓았을 때 마지막 주소를 넘지 않는 항목 */
export const fitting = (items: Point[], start: number) => {
  const shift = start - Math.min(...items.map(({ address }) => address));
  return items.filter((point) => point.address + shift + countOf(point) <= SPACE);
};

/** 고른 주소들을 마지막 항목의 끝까지 넓힌다 */
export function throughEnd(slots: Map<number, Slot[]>, run: number[]): number[] {
  const last = run.at(-1)!;
  const slot = slots.get(last)?.[0];
  return slot ? [...run, ...Array.from({ length: slot.count - slot.offset - 1 }, (_, at) => last + at + 1)] : run;
}

/** 항목들을 서로의 간격을 지켜 이 주소부터 놓는다. 겹치는 항목은 바뀌고, 같은 자리의 이름은 남는다. */
export function pasteAt(points: Point[], items: Point[], area: Area, start: number): Point[] {
  const shift = start - Math.min(...items.map(({ address }) => address));
  const kept = fitting(items, start);
  const moved = kept.map((point) => tidyPoint({ ...point, area, address: point.address + shift, access: area === 'input' || area === 'discrete' ? 'r' : point.access }));
  const next = [...points];
  const placed: Point[] = [];
  for (const [at, point] of moved.entries()) {
    const under = next.filter((other) => !placed.includes(other) && overlaps(other, point));
    const same = under.find((other) => other.address === point.address);
    const index = same ? next.indexOf(same) : -1;
    const others = next.filter((other) => !under.includes(other));
    const made = { ...point, name: same?.name ?? renamed(others, kept[at]!, point.address) };
    placed.push(made);
    if (index >= 0) next[index] = made;
    else next.push(made);
    next.splice(0, next.length, ...next.filter((other) => other === made || !under.includes(other)));
  }
  return next;
}

/** 고른 항목들을 바로 뒤의 빈 주소에 하나 더 만든다. 자리가 없으면 그대로 돌려준다. */
export function duplicatePoints(points: Point[], items: Point[]): Point[] {
  const { area } = items[0]!;
  const first = Math.min(...items.map(({ address }) => address));
  const end = Math.max(...items.map((point) => point.address + countOf(point)));
  const there = points.filter((point) => point.area === area);
  for (let start = end; start + end - first <= SPACE; start++) {
    if (!items.some((point) => there.some((other) => overlaps(other, { ...point, address: point.address + start - first })))) return pasteAt(points, items, area, start);
  }
  return points;
}
