import { findPoints } from './find';
import { describe, expect, it } from 'vitest';
import { causeSides, formatAddress, parseAddress } from './address';
import { countOf, mcpCommand, orderOf } from './connect';
import { change, isDirty, nextPoint, parseNumbers, parsePaste, redo, slug, startDraft, tidyPoint, undo } from './edit';
import { EXAMPLES } from './examples';
import { explain } from './messages';
import { NOTATIONS, type BaseMap, type Point } from './types';
import { choicesOf, match, textOf } from './chat';
import { applied, blocker, countIn, duplicatePoints, fillWith, fitting, jump, pasteAt, pointFor, retype, slotsOf, spread, throughEnd, typeFor, typeForWidth, withValue } from './sheet';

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
  it('puts a new point at a free address', () => {
    const taken = [point(), point({ name: 'b', address: 1, type: 'float32' }), point({ name: 'c', address: 4 }), point({ name: 'd', area: 'input', address: 3 })];
    expect(nextPoint(taken, taken[0])).toMatchObject({ area: 'holding', address: 3 });
    expect(nextPoint(taken, taken[1])).toMatchObject({ address: 5, type: 'float32' });
    expect(nextPoint([point(), point({ name: 'z', address: 65535 })])).toMatchObject({ address: 1 });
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

describe('connecting', () => {
  it('counts registers and picks the byte order', () => {
    expect((['bool', 'uint8', 'int16', 'float32', 'uint64'] as const).map((type) => countOf({ type }))).toEqual([1, 1, 1, 2, 4]);
    expect(countOf({ type: 'string', length: 5 })).toBe(3);
    expect(orderOf(point(), map)).toBe('AB');
    expect(orderOf(point({ type: 'float32' }), map)).toBe('ABCD');
    expect(orderOf(point({ type: 'float32', order: 'CDAB' }), map)).toBe('CDAB');
  });
  it('writes a complete client in every language', () => {
    const target = { host: '127.0.0.1', port: 5020, unit: 2 };
    for (const { id, code } of EXAMPLES)
      for (const area of ['holding', 'input', 'coil', 'discrete'] as const) {
        const text = code(point({ name: 'a\n; b', area, address: 7, type: area === 'holding' || area === 'input' ? 'float32' : 'bool' }), map, target);
        expect(text, id).toMatch(/127\.0\.0\.1/);
        expect(text, id).toContain('7, ');
        expect(text, id).not.toContain('undefined');
        expect(text.split('\n').filter((line) => line.trim().startsWith('; b')), id).toEqual([]);
      }
  });
  it('keeps Windows paths intact', () => {
    expect(mcpCommand.toml('C:\\FieldMock\\fieldmock.exe')).toContain("command = 'C:\\FieldMock\\fieldmock.exe'");
    expect(JSON.parse(mcpCommand.json('C:\\a.exe')).mcpServers.fieldmock).toEqual({ command: 'C:\\a.exe', args: ['mcp'] });
  });
});

describe('sheet', () => {
  const points: Point[] = [
    { name: 'a', area: 'holding', address: 2, type: 'float32' },
    { name: 'b', area: 'input', address: 2, type: 'uint16' },
    { name: 'c', area: 'holding', address: 30, type: 'uint16' },
  ];

  it('lays points out by register', () => {
    const slots = slotsOf(points, 'holding');
    expect([...slots.keys()]).toEqual([2, 3, 30]);
    expect(slots.get(3)).toEqual([{ index: 0, offset: 1, count: 2 }]);
    expect(jump(slots, 2, 1, 99)).toBe(30);
    expect(jump(slots, 30, -1, 0)).toBe(2);
    expect(jump(slots, 30, 1, 30)).toBe(30);
  });

  it('makes a point that can hold the typed value', () => {
    const type = (text: string) => pointFor(points, 'holding', 9, text)?.type;
    expect(['5', '-5', '70000', '-40000', '1.5', 'abc', ''].map(type)).toEqual(['uint16', 'int16', 'uint32', 'int32', 'float32', undefined, undefined]);
    expect(['12345678901', '-3000000000', '1e30'].map(type)).toEqual(['uint64', 'int64', 'float64']);
    expect(pointFor(points, 'holding', 9, '5', 'float64')).toMatchObject({ type: 'float64', source: { kind: 'fixed', value: 5 } });
    expect(pointFor(points, 'holding', 9, 'AB', 'string')).toMatchObject({ type: 'string', length: 16, source: { value: 'AB' } });
    expect(pointFor(points, 'coil', 9, '1')).toMatchObject({ type: 'bool', access: 'rw', source: { kind: 'fixed', value: true } });
    expect(pointFor(points, 'discrete', 9, '7')).toBeNull();
  });

  it('grows the type for a value that does not fit', () => {
    const type = (text: string, fields: Partial<Point> = {}) => typeFor({ ...points[2], ...fields }, text);
    expect(['5', '65535', '70000', '-5', '-40000', '1.5', '5000000000', 'x'].map((text) => type(text))).toEqual(['uint16', 'uint16', 'uint32', 'int16', 'int32', 'float32', 'uint64', 'uint16']);
    expect(type('6553.5', { scale: 0.1 })).toBe('uint16');
    expect(type('6553.6', { scale: 0.1 })).toBe('uint32');
    expect(type('70000', { type: 'float32' })).toBe('float32');
    const next: Point = { name: 'd', area: 'holding', address: 31, type: 'uint16' };
    expect(blocker([...points, next], points[2], 'uint32')?.name).toBe('d');
    expect(blocker(points, points[2], 'uint64')).toBeUndefined();
  });

  it('fills the chosen cells with a type', () => {
    const at = (points: Point[]) => points.map(({ name, address, type }) => `${name} ${address} ${type}`);
    expect(at(retype([], 'holding', [[50, 51, 52, 53]], 'uint32').points)).toEqual(['p50 50 uint32', 'p52 52 uint32']);
    expect(at(retype([], 'holding', [[50, 51, 52]], 'uint32').points)).toEqual(['p50 50 uint32']);
    expect(at(retype([], 'holding', [[50]], 'uint64').points)).toEqual(['p50 50 uint64']);
    const pair: Point[] = [{ name: 'x', area: 'holding', address: 60, type: 'uint16' }, { name: 'y', area: 'holding', address: 61, type: 'uint16' }];
    expect(at(retype(pair, 'holding', [[60, 61]], 'uint32').points)).toEqual(['x 60 uint32']);
    expect(retype(pair, 'holding', [[60]], 'uint32').blocked?.by.name).toBe('y');
    expect(at(retype([{ ...pair[0], type: 'uint32' }], 'holding', [[61]], 'int32').points)).toEqual(['x 60 int32']);
  });

  it('copies a point into the free cells', () => {
    const from: Point = { name: 'a', area: 'holding', address: 20, type: 'uint32' };
    const at = (points: Point[]) => points.map(({ name, type }) => `${name} ${type}`);
    expect(at(fillWith([from], 'holding', [[20, 21, 22, 23, 24]], from))).toEqual(['a uint32', 'p22 uint32', 'p24 uint32']);
    expect(at(fillWith([from], 'holding', [[20], [30], [40]], from))).toEqual(['a uint32', 'p30 uint32', 'p40 uint32']);
    expect(at(fillWith([from, { ...from, name: 'b', address: 23, type: 'uint16' }], 'holding', [[20, 21, 22, 23, 24, 25]], from))).toEqual(['a uint32', 'b uint16', 'p24 uint32']);
    expect([countIn([[1, 2, 3, 4]], 'uint32'), countIn([[1, 2, 3], [11, 12, 13]], 'uint32'), countIn([[1]], 'uint32')]).toEqual([2, 2, 0]);
  });

  it('uses the width of the selection for a typed value', () => {
    expect([typeForWidth(1, '5'), typeForWidth(2, '5'), typeForWidth(3, '-5'), typeForWidth(2, '1.5'), typeForWidth(4, '5'), typeForWidth(2, 'x')]).toEqual([undefined, 'uint32', 'int32', 'float32', 'uint64', undefined]);
  });

  it('knows which points the running server already has', () => {
    const saved = { order: 'ABCD', points } as BaseMap;
    const change = (fields: Partial<Point>) => applied({ ...saved, points: [] }, saved, { ...points[2], ...fields });
    expect([change({}), change({ unit: 'V' }), change({ type: 'uint32' }), change({ name: 'new' })]).toEqual([true, true, false, false]);
    expect(applied(saved, undefined, points[2])).toBe(true);
  });

  it('changes or clears a value', () => {
    expect(withValue(points[2], '12')?.source).toEqual({ kind: 'fixed', value: 12 });
    expect(withValue({ ...points[2], source: { kind: 'fixed', value: 1 } }, '')).toEqual(points[2]);
    expect(withValue(points[2], 'x')).toBeNull();
  });

  it('spreads a copied block without wrapping to the next row', () => {
    expect(spread('1\t2\n\t4\n', 8, 10)).toEqual([[8, '1'], [9, '2'], [19, '4']]);
    expect(spread('1\t2', 9, 10)).toEqual([[9, '1']]);
  });
});

describe('commands', () => {
  const command = (name: string, address: string, writable = false, locked = false) => ({ name, address, readable: true, writable, locked, description: '', unit: '', dataType: 'uint16' });
  const choices = choicesOf([command('voltage', '40001'), command('status', '40011', true), command('low voltage', '40012')]);
  const names = (text: string) => match(choices, text, ['읽기', '쓰기']).map(({ command, write }) => `${write ? 'w' : 'r'} ${command.name}`);

  it('offers a write only where the server allows it', () => {
    expect(names('')).toEqual(['r voltage', 'r status', 'w status', 'r low voltage']);
    expect(names('쓰기')).toEqual(['w status']);
  });

  it('shows writes that the map could allow', () => {
    expect(choicesOf([command('power', '40005', false, true)]).map(({ write }) => write)).toEqual([false, true]);
    expect(textOf('47 45 54 20 2F 61 0D 0A 0D 0A')).toBe('GET /a');
    expect(textOf('47 45 54 20 FF')).toBe('47 45 54 20 FF');
    expect(textOf('68 04 07 00')).toBe('68 04 07 00');
    expect(choicesOf([{ ...command('start', 'C_SC_NA_1:200', true), readable: false }]).map(({ write }) => write)).toEqual([true]);
  });

  it('finds commands by name, address and action', () => {
    expect(names('volt')).toEqual(['r voltage', 'r low voltage']);
    expect(names('write status')).toEqual(['w status']);
    expect(names('40012')).toEqual(['r low voltage']);
    expect(names('nothing')).toEqual([]);
  });
});

it('pastes whole points and duplicates them behind', () => {
  const u32 = (name: string, address: number, extra = {}) => ({ name, area: 'holding', address, type: 'uint32', access: 'rw', ...extra }) as Point;
  const points = [u32('volt', 0, { scale: 0.1, unit: 'V' }), u32('p2', 2), u32('amp', 10)];
  // 빈 곳에는 모양까지, 이미 있는 자리에는 이름을 남기고 놓는다
  expect(pasteAt(points, points.slice(0, 2), 'holding', 20).slice(3)).toMatchObject([{ name: 'volt_2', address: 20, scale: 0.1, unit: 'V' }, { name: 'p22', address: 22 }]);
  expect(pasteAt(points, [points[0]!], 'holding', 10)).toMatchObject([{ name: 'volt' }, { name: 'p2' }, { name: 'amp', address: 10, scale: 0.1 }]);
  // 반만 겹치는 항목은 바뀐다
  expect(pasteAt(points, [points[0]!], 'holding', 9).map(({ name, address }) => [name, address])).toEqual([['volt', 0], ['p2', 2], ['volt_2', 9]]);
  expect(pasteAt(points, [points[0]!], 'holding', 65535)).toEqual(points);
  expect(pasteAt(points, [points[0]!], 'input', 0).at(-1)).toMatchObject({ area: 'input', access: 'r' });
  expect(fitting([0, 2, 4].map((address) => u32(`a${address}`, address)), 65532)).toHaveLength(2);
  // 끌어 고른 마지막 칸이 두 칸짜리 항목이면 그 끝까지다
  expect(throughEnd(slotsOf(points, 'holding'), [0, 1, 2])).toEqual([0, 1, 2, 3]);
  expect(throughEnd(slotsOf(points, 'holding'), [0, 1])).toEqual([0, 1]);
  // 뒤쪽 빈자리를 찾는다
  expect(duplicatePoints(points, [points[0]!]).at(-1)).toMatchObject({ name: 'volt_2', address: 4 });
  expect(duplicatePoints(points, points.slice(0, 2)).slice(3).map(({ address }) => address)).toEqual([4, 6]);
  const pair = [{ name: 'lo', area: 'holding', address: 0, type: 'uint8', byte: 'low', access: 'rw' }, { name: 'hi', area: 'holding', address: 0, type: 'uint8', byte: 'high', access: 'rw' }] as Point[];
  expect(duplicatePoints(pair, pair).map(({ name, address }) => [name, address])).toEqual([['lo', 0], ['hi', 0], ['lo_2', 1], ['hi_2', 1]]);
});

describe('finding points', () => {
  it('needs every word, in any field', () => {
    const points = [
      { name: 'Motor speed', area: 'holding', address: 4, type: 'uint16', unit: 'rpm' },
      { name: '온도', area: 'holding', address: 8, type: 'float32', unit: '°C', description: 'Motor winding' },
    ] as Point[];
    const find = (text: string) => findPoints(points, text, (point) => String(40001 + point.address));
    expect(find('  ')).toBeNull();
    expect(find('motor')).toEqual([0, 1]);
    expect(find('motor FLOAT')).toEqual([1]);
    expect(find('40005')).toEqual([0]);
    expect(find('nothing')).toEqual([]);
  });
});
