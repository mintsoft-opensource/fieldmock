import { AREAS, type Area, type BaseMap, type Cause, type Notation } from './types';

const DIGITS: Record<Area, number> = { coil: 0, discrete: 1, input: 3, holding: 4 };

export function formatAddress(area: Area, address: number, notation: Notation): string {
  switch (notation) {
    case 'zero':
      return String(address);
    case 'one':
      return String(address + 1);
    case 'hex':
      return `0x${address.toString(16).toUpperCase().padStart(4, '0')}`;
    case 'modicon':
      return `${DIGITS[area]}${String(address + 1).padStart(address < 9999 ? 4 : 5, '0')}`;
  }
}

/** 화면에 입력한 주소를 0부터 시작하는 주소로 바꾼다. 읽을 수 없으면 null. */
export function parseAddress(text: string, notation: Notation): { area?: Area; address: number } | null {
  const trimmed = text.trim();
  const valid = (address: number) => (address >= 0 && address <= 65535 ? address : null);
  if (notation === 'hex') {
    const digits = trimmed.replace(/^0x/i, '').replace(/h$/i, '');
    const address = /^[0-9a-f]+$/i.test(digits) ? valid(parseInt(digits, 16)) : null;
    return address === null ? null : { address };
  }
  if (!/^\d+$/.test(trimmed)) return null;
  const number = Number(trimmed);
  if (notation !== 'modicon') {
    const address = valid(notation === 'one' ? number - 1 : number);
    return address === null ? null : { address };
  }
  const base = trimmed.length >= 6 ? 100_000 : 10_000;
  const area = (Object.keys(DIGITS) as Area[]).find((key) => DIGITS[key] === Math.floor(number / base));
  const address = valid((number % base) - 1);
  return area && address !== null ? { area, address } : null;
}

/** 엔진은 원인을 0부터 센 주소로 말한다. 맵에 적힌 표기로 바꿔야 규격서와 맞춰 볼 수 있다. */
export function causeSides(cause: Cause, causes: Cause[], map: BaseMap | null | undefined, name: string): [string, string] {
  const point = map?.points.find((point) => point.name === name);
  if (cause.kind !== 'address' || !map || !point || point.at !== undefined) return [cause.reader, cause.device];
  const moved = causes.find((other) => other.kind === 'area')?.device;
  const show = (text: string, area: Area) => (/^\d+$/.test(text) ? formatAddress(area, Number(text), map.notation) : text);
  return [show(cause.reader, point.area), show(cause.device, AREAS.find((area) => area === moved) ?? point.area)];
}
