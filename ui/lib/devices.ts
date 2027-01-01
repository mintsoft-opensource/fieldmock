import { term } from './protocol-text';
import type { Language } from './preferences';
import { DEFAULT_PROTOCOL, familyOf, type Protocol, transportOf } from './protocols';
import type { Device, DeviceConfig, MapSummary, Snapshot } from './types';

export const protocolOf = (protocols: Protocol[], config: DeviceConfig) => protocols.find((protocol) => protocol.id === (config.protocol ?? DEFAULT_PROTOCOL));

/** 접속도 요청도 없이 발행만 하는 서버. 받는 쪽을 알 수 없다 */
export const isBroadcast = (config: DeviceConfig) => config.protocol === 'dds';

/** 수집기에 적을 접속점. 이 기기가 밖으로 접속하면 앞에 화살표를 붙인다. */
export function placeOf(protocol: Protocol | undefined, config: DeviceConfig): string {
  const transport = transportOf(protocol, config.options);
  if (transport === 'serial') return String(config.options?.serial ?? '');
  if (transport !== 'client') return `${config.host}:${config.port}`;
  const target = config.options?.target ?? protocol?.fields.find((field) => field.key === 'target')?.default;
  // DDS 는 포트를 고르지 않고 도메인 번호로 정한다 (DDSI-RTPS 9.6.1.1)
  return target ? `→ ${target}` : `239.255.0.1:${7400 + 250 * Number(config.options?.domain ?? 0)}`;
}

export const unitOf = (protocol: Protocol | undefined, config: DeviceConfig, language: Language) => (protocol?.unit ? `${term(protocol.unit.label, language)} ${config.unitId}` : null);

export const isStale = (device: Device) => device.running && !!device.note?.startsWith('still running the previous map');

export function rootOf(maps: MapSummary[], id: string): string {
  let current = id;
  for (let hops = 0; hops < 50; hops++) {
    const base = maps.find((map) => map.id === current)?.base;
    if (!base) break;
    current = base;
  }
  return current;
}

/** 기준 맵이 바뀌면 변형의 내용도 바뀌므로 상위 맵의 버전까지 잇는다 */
export function revisionOf(maps: MapSummary[], id: string | null): string {
  const chain: string[] = [];
  let map = maps.find((map) => map.id === id);
  while (map && chain.length < 50) {
    chain.push(map.rev);
    const base = map.base;
    map = maps.find((other) => other.id === base);
  }
  return chain.join();
}

export const firstReady = (protocols: Protocol[], family: string) => {
  const own = protocols.filter((protocol) => protocol.family === family);
  return own.find((protocol) => protocol.ready) ?? own[0];
};

/** 기기끼리 포트를 함께 쓰지 못하는 프로토콜은 비어 있는 다음 포트를 준다. */
export function freePort(snapshot: Snapshot | null, protocol: Protocol, self: string): number {
  let port = protocol.defaultPort ?? 5020;
  const used = (snapshot?.devices ?? []).filter(({ config }) => config.id !== self && !(protocol.unit && (config.protocol ?? DEFAULT_PROTOCOL) === protocol.id)).map(({ config }) => config.port);
  while (used.includes(port) && port < 65535) port++;
  return port;
}

export function freeUnit(snapshot: Snapshot | null, protocol: Protocol, port: number, self: string): number {
  const { min, max } = protocol.unit ?? { min: 1, max: 1 };
  const used = (snapshot?.devices ?? []).filter(({ config }) => config.port === port && config.id !== self).map(({ config }) => config.unitId);
  for (let unit = Math.max(1, min); unit <= max; unit++) if (!used.includes(unit)) return unit;
  return Math.max(1, min);
}

export function newDevice(snapshot: Snapshot, protocols: Protocol[], map: MapSummary, wanted?: string): DeviceConfig {
  const family = familyOf(map);
  const protocol = protocols.find((protocol) => protocol.id === wanted && protocol.family === family && protocol.ready) ?? firstReady(protocols, family);
  const port = protocol ? freePort(snapshot, protocol, '') : 5020;
  return { id: '', name: map.name, map: map.id, protocol: protocol?.id, options: {}, host: '127.0.0.1', port, unitId: protocol ? freeUnit(snapshot, protocol, port, '') : 1 };
}

/** 여러 대를 한 번에 만들 수 있는지. 기기마다 접속할 서버나 필수 값이 다르면 하나씩 만들어야 한다. */
export const canBatch = (protocol: Protocol) =>
  ['tcp', 'udp'].includes(transportOf(protocol, {})) && !protocol.fields.some((field) => field.required && field.default === null);
