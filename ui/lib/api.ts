import { Channel, invoke } from '@tauri-apps/api/core';
import { getCurrentWebview } from '@tauri-apps/api/webview';

export interface Info {
  workspace: string | null;
  executable: string;
  version: string;
}

export const call = <T>(method: string, params: object = {}) => invoke<T>('call', { method, params });
export const appInfo = () => invoke<Info>('app_info');
export const chooseWorkspace = () => invoke<string | null>('choose_workspace');
export const setZoom = (factor: number) => invoke<void>('set_zoom', { factor });
/** 작업 폴더를 파일 관리자로, 나머지는 브라우저로 연다 */
export const show = (what: 'folder' | 'releases' | 'licenses') => invoke<void>('show', { what });
export const openSample = () => invoke<string>('open_sample');
export const chooseFiles = () => invoke<string[]>('choose_files');
/** 끌어다 놓은 엑셀이나 CSV 의 내용. data 는 Base64 다 */
export const readTable = (path: string) => invoke<{ name: string; data: string }>('read_table', { path });
/** 저장할 곳을 물어 저장한다. 취소하면 null 이다 */
export const saveFile = (name: string, data: string) => invoke<string | null>('save_file', { name, data });
/** 창으로 파일을 끌어 오는 동안 true, 나가면 false, 놓으면 경로를 알린다 */
export const watchDrops = (onOver: (over: boolean) => void, onDrop: (files: string[]) => void) =>
  getCurrentWebview().onDragDropEvent(({ payload }) => {
    if (payload.type === 'enter') onOver(payload.paths.length > 0);
    else if (payload.type === 'leave') onOver(false);
    else if (payload.type === 'drop') {
      onOver(false);
      if (payload.paths.length) onDrop(payload.paths);
    }
  });

/** 사용자가 등록한 CLI */
export interface CustomCli {
  name: string;
  /** Agent Client Protocol 로 여는 명령 */
  acp: string;
}
export interface AiCli {
  id: string;
  name: string;
  installed: boolean;
  custom?: CustomCli;
}
export interface Choice {
  id: string;
  name: string;
}
export type AiEvent =
  | { kind: 'session'; id: string }
  | { kind: 'text'; text: string }
  /** 앞의 말에 이어지는 조각 */
  | { kind: 'chunk'; text: string }
  | { kind: 'step'; id: string; tool: string }
  | { kind: 'stepDone'; id: string; failed: boolean }
  | { kind: 'failed'; text: string }
  | { kind: 'ask'; id: string; title: string; details: string; options: Choice[] }
  | { kind: 'login'; reason: string; methods: Choice[] };
export const aiClis = () => invoke<AiCli[]>('ai_clis');
export const saveCli = (cli: CustomCli) => invoke<void>('ai_cli_save', { cli });
export const removeCli = (name: string) => invoke<void>('ai_cli_remove', { name });
/** 고르지 않으면 거절이다 */
export const aiAnswer = (id: string, option: string | null) => invoke<void>('ai_answer', { answer: { id, option } });
export const aiStop = () => invoke<void>('ai_stop');
/** 답이 끝나면 풀린다. 그동안 일어난 일은 onEvent 로 온다 */
export function aiSend(request: { tool: string; prompt: string; session: string | null; login: string | null; files: string[] }, onEvent: (event: AiEvent) => void): Promise<void> {
  const events = new Channel<AiEvent>();
  events.onmessage = onEvent;
  return invoke('ai_send', { request, events });
}

/** 서버의 맵에 있는 항목 하나 */
export interface ChatCommand {
  name: string;
  address: string;
  description: string;
  unit: string;
  dataType: string;
  /** 거짓이면 쓰기만 된다 (IEC 104 의 명령 항목) */
  readable: boolean;
  writable: boolean;
  /** 맵에서 허용하면 쓸 수 있다 */
  locked: boolean;
}
/** 양쪽 소켓의 주소. 직렬 포트면 둘 다 이쪽 포트다. 접속하지 못했으면 from 이 null 이다 */
export interface ChatLink {
  from: string | null;
  to: string;
}
export type ChatFailure = { kind: 'exception'; code: number } | { kind: 'status'; code: string } | { kind: 'timeout' } | { kind: 'unmapped' } | { kind: 'wrongType' } | { kind: 'refused'; detail: string };
export interface ChatReply {
  frames: [string, string][];
  value: string | null;
  tookMs: number;
  failure: ChatFailure | null;
  link: ChatLink;
}
export const openChat = (device: string, port: string | null) => invoke<{ id: number; commands: ChatCommand[]; link: ChatLink; failure: ChatFailure | null }>('chat_open', { device, port });
export const chatCommands = (id: number) => invoke<ChatCommand[]>('chat_commands', { id });
/** 값이 null 이면 읽는다 */
export const chatSend = (id: number, point: string, value: string | null) => invoke<ChatReply>('chat_send', { id, point, value });
export const closeChat = (id: number) => invoke<void>('chat_close', { id }).catch(() => {});
