import type { Area, BaseMap, DataType, Order, Point } from './types';

export const READ_FUNCTION: Record<Area, string> = { coil: '01', discrete: '02', holding: '03', input: '04' };

/** 클라이언트가 읽을 레지스터(코일은 비트) 수 */
export function countOf(point: Pick<Point, 'type' | 'length'>): number {
  if (point.type === 'string') return Math.ceil((point.length ?? 2) / 2);
  const bits = Number(/\d+$/.exec(point.type as DataType)?.[0] ?? 16);
  return Math.max(1, bits / 16);
}

export function orderOf(point: Point, map: BaseMap): Order | null {
  if (['bool', 'int8', 'uint8', 'string'].includes(point.type)) return null;
  return point.order ?? (countOf(point) > 1 ? map.order : (map.order16 ?? 'AB'));
}

export const mcpCommand = {
  claude: (path: string) => `claude mcp add --scope user fieldmock -- "${path}" mcp`,
  codex: (path: string) => `codex mcp add fieldmock -- "${path}" mcp`,
  gemini: (path: string) => `gemini mcp add --scope user fieldmock "${path}" mcp`,
  /** 작은따옴표 문자열은 Windows 경로의 \ 를 그대로 둔다 */
  toml: (path: string) => `[mcp_servers.fieldmock]\ncommand = ${path.includes("'") ? JSON.stringify(path) : `'${path}'`}\nargs = ["mcp"]`,
  json: (path: string) => JSON.stringify({ mcpServers: { fieldmock: { command: path, args: ['mcp'] } } }, null, 2),
  plain: (path: string) => `"${path}" mcp`,
};
