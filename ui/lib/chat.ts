import type { ChatCommand } from './api';

/** 고를 수 있는 명령 하나. 쓸 수 있거나 허용할 수 있는 항목은 읽기와 쓰기 두 개가 된다. */
export interface Choice {
  command: ChatCommand;
  write: boolean;
}

export const choicesOf = (commands: ChatCommand[]): Choice[] => commands.flatMap((command) => [...(command.readable ? [{ command, write: false }] : []), ...(command.writable || command.locked ? [{ command, write: true }] : [])]);

export const same = (choice: Choice, other: Choice | null) => !!other && choice.write === other.write && choice.command.name === other.command.name;

/** 적은 낱말이 모두 들어 있는 명령을 찾는다. 이름이 그 말로 시작하는 것이 먼저다. */
export function match(choices: Choice[], text: string, [read, write]: [string, string]): Choice[] {
  const words = text.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return choices;
  const found = choices.filter(({ command, write: writes }) => {
    const all = [writes ? `${write} write` : `${read} read`, command.name, command.address, command.description].join(' ').toLowerCase();
    return words.every((word) => all.includes(word));
  });
  const starts = ({ command }: Choice) => words.some((word) => command.name.toLowerCase().startsWith(word) || command.address.toLowerCase() === word);
  return [...found.filter(starts), ...found.filter((choice) => !starts(choice))];
}

/** HTTP 처럼 글자로 주고받는 것은 글자로, 나머지는 받은 바이트 그대로 보인다 */
export function textOf(hex: string): string {
  if (!/^(47 45 54|50 55 54|50 4F 53 54|48 54 54 50 2F) /.test(hex) || hex.endsWith('…')) return hex;
  try {
    return new TextDecoder('utf-8', { fatal: true }).decode(Uint8Array.from(hex.split(' '), (byte) => parseInt(byte, 16))).replaceAll('\r', '').trimEnd();
  } catch {
    return hex;
  }
}
