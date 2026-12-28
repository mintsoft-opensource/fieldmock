import { describe, expect, it } from 'vitest';
import { causeSides, formatAddress, parseAddress } from './address';
import { change, isDirty, nextPoint, parseNumbers, parsePaste, redo, slug, startDraft, tidyPoint, undo } from './edit';
import { explain } from './messages';
import { NOTATIONS, type BaseMap, type Point } from './types';

const point = (fields: Partial<Point> = {}): Point => ({ name: 'a', area: 'holding', address: 0, type: 'uint16', ...fields });
const map: BaseMap = { id: 'm', name: 'M', notation: 'modicon', unmapped: 'error', order: 'ABCD', points: [point()] };

describe('address', () => {
  it('round-trips in every notation', () => {
    for (const notation of NOTATIONS)
      for (const address of [0, 9997, 9998, 9999, 65535])
        expect(parseAddress(formatAddress('input', address, notation), notation)?.address).toBe(address);
  });
  it('reads the area from modicon addresses', () => {
    expect(parseAddress('40001', 'modicon')).toEqual({ area: 'holding', address: 0 });
    expect(parseAddress('30010', 'modicon')).toEqual({ area: 'input', address: 9 });
    expect(parseAddress('40000', 'modicon')).toBeNull();
    expect(parseAddress('0', 'one')).toBeNull();
    expect(parseAddress('1.5', 'zero')).toBeNull();
  });
});

describe('editing', () => {
  it('adds a point right after the previous one', () => {
    expect(nextPoint([point({ type: 'float32', address: 4 })])).toMatchObject({ address: 6, type: 'float32', name: 'point' });
  });
  it('drops settings that no longer fit the type', () => {
    expect(tidyPoint(point({ order: 'CDAB', scale: 0.1 }))).toEqual(point({ scale: 0.1 }));
    expect(tidyPoint(point({ area: 'coil', scale: 0.1, bits: [{ name: 'x', bit: 0 }] }))).toEqual(point({ area: 'coil', type: 'bool' }));
  });
  it('pastes rows and counts the ones it cannot read', () => {
    const out = parsePaste('40001\ta\tuint16\t0.1\tV\n40003\tcurrent\tFloat32\nabc\tx\n', 'modicon', [point()]);
    expect(out.skipped).toBe(1);
    expect(out.points).toEqual([
      { name: 'a_2', area: 'holding', address: 0, type: 'uint16', access: 'rw', scale: 0.1, unit: 'V' },
      { name: 'current', area: 'holding', address: 2, type: 'float32', access: 'rw' },
    ]);
  });
  it('undoes and redoes', () => {
    const draft = change(startDraft(map, 'r'), { ...map, name: 'N' });
    expect(isDirty(draft)).toBe(true);
    expect(isDirty(undo(draft))).toBe(false);
    expect(redo(undo(draft)).map.name).toBe('N');
    expect(change(draft, { ...draft.map })).toBe(draft);
  });
  it('makes ids and number lists', () => {
    expect(slug('ACME PM-100', () => false)).toBe('acme-pm-100');
    expect(slug('전력량계', (id) => id === 'map')).toBe('map-2');
    expect(parseNumbers('1, 100 -1,1', true)).toEqual([1, 100, -1]);
    expect(parseNumbers('1.5', true)).toBeNull();
  });
});

describe('messages', () => {
  it('translates engine errors and keeps unknown ones', () => {
    expect(explain('port 5020 is already in use by another program', 'ko')).toContain('5020');
    expect(explain('port 5020 is already in use by another program', 'ko')).not.toContain('already');
    expect(explain('something new', 'ko')).toBe('something new');
    expect(explain('something new', 'en')).toBe('something new');
  });
});

it('비교 원인의 주소를 맵의 표기로 바꾼다', () => {
  const map = { id: 'a', name: 'a', notation: 'modicon', unmapped: 'error', order: 'ABCD', points: [{ name: 'v', area: 'holding', address: 0, type: 'uint16' }] } as const;
  const address = { kind: 'address', reader: '0', device: '1' };
  expect(causeSides(address, [address], map as never, 'v')).toEqual(['40001', '40002']);
  expect(causeSides(address, [address, { kind: 'area', reader: 'holding', device: 'input' }], map as never, 'v')).toEqual(['40001', '30002']);
  const tag = { kind: 'address', reader: 'D100', device: 'D101' };
  expect(causeSides(tag, [tag], map as never, 'v')).toEqual(['D100', 'D101']);
});
