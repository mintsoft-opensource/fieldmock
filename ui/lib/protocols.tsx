'use client';

import { createContext, useContext } from 'react';

export interface OptionField {
  key: string;
  label: string;
  kind: 'text' | 'number' | 'select' | 'flag';
  default: string | number | boolean | null;
  choices: string[];
  min: number | null;
  max: number | null;
  required: boolean;
  help: string;
}

export type Transport = 'tcp' | 'udp' | 'serial' | 'client' | 'raw';

export interface Protocol {
  id: string;
  name: string;
  family: string;
  support: 'full' | 'partial' | 'notFeasible';
  ready: boolean;
  note: string;
  transports: Transport[];
  standardPort: number | null;
  defaultPort: number | null;
  shared: boolean;
  unit: { label: string; min: number; max: number } | null;
  fields: OptionField[];
  address: string;
  examples: string[];
  order: string;
  verify: 'wire' | 'store';
  /** 주소가 메모리 자리라 바이트 순서와 없는 주소의 응답이 뜻을 가진다 */
  memory: boolean;
  /** 변형으로 주소를 밀 수 있다 */
  shift: boolean;
}

export const MODBUS = 'modbus';
export const DEFAULT_PROTOCOL = 'modbus-tcp';
/** 앱이 클라이언트가 되어 접속할 수 있는 프로토콜. 엔진의 `poll::TALKS` 와 같다 */
export const TALKS = [DEFAULT_PROTOCOL, 'modbus-rtu', 'modbus-ascii', 's7', 'mc', 'fins', 'mewtocol', 'ads', 'enip', 'opcua', 'bacnet', 'iec104', 'mqtt', 'http', 'coap', 'dnp3', 'dlt645', 'cjt188', 'iec61850', 'mtconnect', 'custom-tcp', 'custom-udp', 'toledo', 'dlt698', 'gdw1376', 'sl651', 'sparkplug', 'focas', 'open-protocol', 'dds', 'gb28181'];
export const SERIAL_KEYS = ['serial', 'baud', 'dataBits', 'parity', 'stopBits'];

const Context = createContext<Protocol[]>([]);
export const ProtocolsProvider = Context.Provider;
export const useProtocols = () => useContext(Context);

export const familyOf = (map: { family?: string | null } | null | undefined) => map?.family ?? MODBUS;

export interface Family {
  id: string;
  name: string;
  ready: boolean;
  protocols: Protocol[];
}

/** 같은 주소를 쓰는 프로토콜을 하나로 묶는다. 맵은 이 단위로 만든다. */
export function families(protocols: Protocol[]): Family[] {
  const out: Family[] = [];
  for (const protocol of protocols) {
    const family = out.find((other) => other.id === protocol.family);
    if (family) family.protocols.push(protocol);
    else out.push({ id: protocol.family, name: '', ready: false, protocols: [protocol] });
  }
  for (const family of out) {
    const [first, ...rest] = family.protocols.map((protocol) => protocol.name);
    const lead = first!.split(' ')[0]!;
    family.name = [first, ...rest.map((name) => (name.startsWith(`${lead} `) ? name.slice(lead.length + 1) : name))].join(' · ');
    family.ready = family.protocols.some((protocol) => protocol.ready);
  }
  return out;
}

/** 기기가 고른 연결 방식. 엔진의 `endpoint_of` 와 같은 순서로 정한다. */
export function transportOf(protocol: Protocol | undefined, options: Record<string, unknown> | undefined): Transport {
  const { transports = [] } = protocol ?? {};
  const chosen = transports.find((transport) => transport === options?.transport);
  if (chosen) return chosen;
  if (transports.includes('serial') && String(options?.serial ?? '').trim()) return 'serial';
  return transports.find((transport) => transport !== 'serial' && transport !== 'raw') ?? transports[0] ?? 'tcp';
}
