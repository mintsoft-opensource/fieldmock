export const AREAS = ['coil', 'discrete', 'input', 'holding'] as const;
export const TYPES = ['bool', 'int8', 'uint8', 'int16', 'uint16', 'int32', 'uint32', 'int64', 'uint64', 'float32', 'float64', 'string'] as const;
export const NOTATIONS = ['modicon', 'zero', 'one', 'hex'] as const;
export const ORDERS = ['ABCD', 'CDAB', 'BADC', 'DCBA'] as const;
export const ORDERS16 = ['AB', 'BA'] as const;
export const SOURCES = ['fixed', 'sine', 'saw', 'square', 'random', 'walk', 'counter'] as const;

export type Area = (typeof AREAS)[number];
export type DataType = (typeof TYPES)[number];
export type Notation = (typeof NOTATIONS)[number];
export type Order = (typeof ORDERS)[number] | (typeof ORDERS16)[number];
export type SourceKind = (typeof SOURCES)[number];
export type Scalar = number | string | boolean;

export interface Source {
  kind: SourceKind;
  value?: Scalar;
  min?: number;
  max?: number;
  periodSec?: number;
  step?: number;
}

export interface BitField {
  name: string;
  bit: number;
  width?: number;
  labels?: Record<string, string>;
}

export interface Point {
  name: string;
  /** Modbus 맵의 주소 */
  area: Area;
  address: number;
  /** Modbus 가 아닌 맵의 주소. 엔진은 이 값이 있으면 area 와 address 를 돌려주지 않는다 */
  at?: string;
  type: DataType;
  order?: Order;
  byte?: 'high' | 'low';
  length?: number;
  scale?: number;
  offset?: number;
  unit?: string;
  description?: string;
  access?: 'r' | 'rw';
  bits?: BitField[];
  source?: Source;
}

export interface BaseMap {
  schema?: number;
  id: string;
  name: string;
  description?: string;
  /** 만든 때. 엔진이 적는다 */
  created?: string;
  /** 주소 체계. 없으면 modbus */
  family?: string;
  notation: Notation;
  unmapped: 'error' | 'zero';
  order: Order;
  order16?: Order;
  points: Point[];
}

export interface Op {
  op: string;
  [field: string]: unknown;
}

export interface VariantMap {
  schema?: number;
  id: string;
  name: string;
  description?: string;
  created?: string;
  base: string;
  ops: Op[];
}

export type MapDoc = BaseMap | VariantMap;
export const isVariant = (doc: MapDoc): doc is VariantMap => 'base' in doc;

export interface Issue {
  code: string;
  rows: number[];
  detail: string;
  message: string;
}

export interface MapDetails {
  map: MapDoc;
  rev: string | null;
  resolved: BaseMap | null;
  issues: Issue[];
  error: string | null;
}

export interface MapSummary {
  id: string;
  name: string;
  description: string;
  /** 없으면 0.0.3 전에 만든 맵 */
  created: string | null;
  /** 파일을 고친 때(ms) */
  modified: number | null;
  base: string | null;
  family: string | null;
  rev: string;
  points: number;
  issues: number;
  error: string | null;
}

export interface DeviceConfig {
  id: string;
  name: string;
  map: string;
  /** 없으면 modbus-tcp */
  protocol?: string;
  options?: Record<string, string | number | boolean>;
  host: string;
  port: number;
  unitId: number;
}

export interface Device {
  config: DeviceConfig;
  running: boolean;
  frozen: boolean;
  note: string | null;
  /** 재현 중인 장애. 멈추면 사라진다 */
  fault: Fault | null;
  /** 이 서버에서 낼 수 있는 장애 */
  faults: FaultKind[];
}

export type FaultKind = 'delay' | 'silent' | 'refuse' | 'close';

export interface Fault {
  kind: FaultKind;
  seconds: number;
  /** Modbus 오류 코드 */
  code: number;
  percent: number;
  scope: 'both' | 'read' | 'write';
}

export interface Snapshot {
  maps: MapSummary[];
  brokenMaps: { id: string; error: string }[];
  devices: Device[];
  devicesError: string | null;
  frames: number;
}

export interface PointView {
  name: string;
  value: Scalar | null;
  text: string;
  raw: number[];
  held: boolean;
  bits?: { name: string; value: number; label: string | null }[];
}

export interface Cause {
  kind: string;
  reader: string;
  device: string;
}

export interface Frame {
  seq: number;
  time: number;
  protocol: string;
  peer: string;
  listener: string;
  unit: number;
  device: string | null;
  request: string;
  response: string | null;
  summary: string;
  exception: number | null;
  problem: 'unknownUnit' | 'malformed' | null;
  /** 이 요청에 낸 장애 */
  fault: FaultKind | null;
}

/** 서버에 접속했거나 요청을 보낸 상대 */
export interface Client {
  peer: string;
  /** 접속이 없는 프로토콜이면 null */
  connected: boolean | null;
  since: number;
  last: number | null;
  requests: number;
}

export interface VariantResult {
  id: string;
  label: string;
  issues: Issue[];
  error: string | null;
  device: DeviceConfig | null;
  /** 기준 맵과 달라진 첫 항목 */
  example: { point: string; causes: Cause[] } | null;
}

export interface ImportPreview {
  headers: string[];
  sample: string[][];
  columns: Record<string, number>;
  points: Point[];
  skipped: { line: number; reason: string }[];
  /** 열 이름이 있는 행 */
  header: number;
  /** 엑셀이 아니면 비어 있다 */
  sheets: string[];
  sheet: string | null;
  /** FieldMock 이 내보낸 파일에 적힌 맵 설정 */
  settings: { name: string; description: string; family: string; notation: Notation; unmapped: BaseMap['unmapped']; order: Order; order16: NonNullable<BaseMap['order16']> } | null;
}
