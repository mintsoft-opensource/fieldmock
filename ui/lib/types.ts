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

export interface ReportRow {
  point: string;
  status: 'match' | 'mismatch' | 'exception' | 'timeout' | 'unpaired';
  expected: string | null;
  actual: string | null;
  causes: Cause[];
  certain: boolean;
  detail: string | null;
}

export interface Report {
  passed: boolean;
  devices: { device: string; name: string; passed: boolean; matched: number; total: number; coincidences: number; rows: ReportRow[] }[];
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
}
