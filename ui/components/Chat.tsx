'use client';

import { cn } from 'cn';
import { ArrowUpIcon, LockIcon, XIcon } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Button } from '@/components/ui/button';
import { type ChatCommand, chatCommands, type ChatFailure, type ChatLink, type ChatReply, chatSend, closeChat, openChat } from '@/lib/api';
import { type Choice, choicesOf, match, same, textOf } from '@/lib/chat';
import { composing } from '@/lib/keys';
import { explain } from '@/lib/messages';
import { usePreferences } from '@/lib/preferences';

type Entry =
  | { kind: 'link'; link: ChatLink; failure: ChatFailure | null }
  | { kind: 'sent'; name: string; value: string | null }
  | { kind: 'reply'; reply: ChatReply; unit: string }
  | { kind: 'failed'; text: string };

/** 한꺼번에 그릴 명령 수. 나머지는 찾아서 고른다. */
const SHOWN = 200;

export const reasonOf = ({ t, language }: Pick<ReturnType<typeof usePreferences>, 't' | 'language'>, failure: ChatFailure, serial: boolean) => {
  if (failure.kind === 'exception') return t('서버가 오류 코드 {0} 로 답했습니다', 'The device replied with error code {0}', [failure.code > 255 ? failure.code.toString(16).toUpperCase() : String(failure.code).padStart(2, '0')]);
  // 숫자는 HTTP 와 CoAP 의 오류 코드이고, 글자는 기기가 값에 붙인 상태다
  if (failure.kind === 'status' && /^[A-Z]/i.test(failure.code)) return t('서버가 이 값을 믿을 수 없다고 표시했습니다 ({0})', 'The device marked this value as unreliable ({0})', [failure.code]);
  if (failure.kind === 'status') return t('서버가 오류 코드 {0} 로 답했습니다', 'The device replied with error code {0}', [failure.code]);
  if (failure.kind === 'unmapped') return t('서버에 없는 주소입니다', 'The device has no such address');
  if (failure.kind === 'wrongType') return t('서버에 있는 값의 타입이 맵과 다릅니다', 'The device has another type at this address');
  // 받을 포트를 다른 프로그램이 쓰고 있거나, 먼저 접속하거나 알려 와야 하는 것이 오지 않았을 때
  if (failure.kind === 'refused' && /^(port \d|this computer|no device has connected|no tightening result|no alarm has|the device accepted|the device did not take|the meter counts|the reply is too large|a parameter set)/.test(failure.detail)) return explain(failure.detail, language);
  if (failure.kind === 'refused' && !serial && /^the (frame|checksum|trailer|reply) /.test(failure.detail)) return t('서버의 응답을 읽을 수 없습니다. 프로토콜과 설정이 서버와 같은지 확인하세요', 'Cannot read the reply. Check that the protocol and settings match the device');
  if (serial)
    return failure.kind === 'refused' && failure.detail.startsWith('cannot open')
      ? t('포트를 열 수 없습니다. 실행 중인 서버나 다른 프로그램이 쓰고 있는지 확인하세요', 'Cannot open the port. Check whether a running server or another program is using it')
      : t('올바른 응답이 없습니다. 배선, 통신 속도, 유닛 ID 를 확인하세요', 'No valid reply. Check the wiring, the baud rate and the unit ID');
  if (failure.kind === 'timeout') return t('응답이 없습니다. 유닛 ID 와 서버 실행을 확인하세요', 'No reply. Check the unit ID and that the server is running');
  return t('접속할 수 없습니다. 서버가 실행 중인지 확인하세요', 'Cannot connect. Check that the server is running');
};

/** 기기에 클라이언트로 접속해, 서버에 설정된 명령을 골라 하나씩 보낸다. */
export function Chat({ device, port, note, shown, onLink, onAllow }: { device: string; /** 이쪽에서 쓸 직렬 포트. TCP 면 null */ port: string | null; /** 쓰기에 관해 미리 알릴 것 */ note: string | null; shown: boolean; /** 접속할 때마다 이쪽 주소를 알린다 */ onLink: (from: string) => void; /** 맵에서 이 항목의 쓰기를 허용한다. 하지 못하면 이유를 던진다 */ onAllow: (device: string, point: string) => Promise<void> }) {
  const { t, language } = usePreferences();
  const id = useRef(0);
  const [commands, setCommands] = useState<ChatCommand[]>([]);
  const [entries, setEntries] = useState<Entry[]>([]);
  const [text, setText] = useState('');
  const [picked, setPicked] = useState(0);
  /** 마지막으로 고른 명령. 보낸 뒤에도, 실패해도 그대로 남아 Enter 로 다시 보낼 수 있다 */
  const [last, setLast] = useState<Choice | null>(null);
  /** 값을 적는 쓰기 명령 */
  const [writing, setWriting] = useState<ChatCommand | null>(null);
  const locked = writing && !commands.find(({ name }) => name === writing.name)?.writable;
  const [busy, setBusy] = useState(true);
  const input = useRef<HTMLInputElement>(null);
  const end = useRef<HTMLDivElement>(null);
  const current = useRef<HTMLButtonElement>(null);
  const from = useRef<string | null>(null);
  const broken = useRef(false);
  const [attempt, setAttempt] = useState(0);

  const read = t('읽기', 'Read');
  const write = t('쓰기', 'Write');
  const choices = useMemo(() => choicesOf(commands), [commands]);
  const found = useMemo(() => (writing ? choices : match(choices, text, [read, write])), [choices, writing, text, read, write]);
  const say = useCallback((...more: Entry[]) => setEntries((entries) => [...entries, ...more]), []);

  useEffect(() => {
    let gone = false;
    setBusy(true);
    void openChat(device, port).then(
      (opened) => {
        if (gone) return void closeChat(opened.id);
        id.current = opened.id;
        from.current = opened.link.from;
        if (opened.link.from) onLink(opened.link.from);
        setCommands(opened.commands);
        say({ kind: 'link', link: opened.link, failure: opened.failure });
        setBusy(false);
      },
      (error) => {
        if (gone) return;
        say({ kind: 'failed', text: explain(error, language) });
        setBusy(false);
        broken.current = true;
      },
    );
    return () => {
      gone = true;
      if (id.current) void closeChat(id.current);
      id.current = 0;
    };
  }, [device, port, say, attempt]);
  // 앱에서 맵을 고쳐 저장하면 보낼 수 있는 명령도 바뀐다
  const reload = useCallback(() => {
    if (id.current) void chatCommands(id.current).then(setCommands, () => {});
  }, []);
  useEffect(() => {
    if (!shown) return;
    // 맵의 문제로 열지 못했으면 고치고 돌아왔을 때 다시 연다
    if (broken.current) setAttempt((attempt) => attempt + 1);
    broken.current = false;
    reload();
    input.current?.focus();
  }, [shown, reload]);
  useEffect(() => {
    end.current?.scrollIntoView({ block: 'end' });
  }, [entries, shown]);
  useEffect(() => {
    current.current?.scrollIntoView({ block: 'nearest' });
  }, [picked, found, last]);

  const send = async (command: ChatCommand, value: string | null) => {
    if (busy) return;
    setBusy(true);
    setPicked(0);
    if (value === null) setText('');
    say({ kind: 'sent', name: command.name, value });
    let failed = true;
    try {
      const reply = await chatSend(id.current, command.name, value);
      // 서버를 껐다 켜면 새로 접속한다
      if (reply.link.from && reply.link.from !== from.current) say({ kind: 'link', link: reply.link, failure: null });
      from.current = reply.link.from;
      if (reply.link.from) onLink(reply.link.from);
      say({ kind: 'reply', reply, unit: command.unit });
      failed = !!reply.failure;
    } catch (error) {
      say({ kind: 'failed', text: explain(error, language) });
    }
    // 실패한 값은 고쳐서 다시 보낼 수 있게 남긴다
    if (!failed) setText('');
    else if (value !== null) input.current?.select();
    setBusy(false);
    reload();
  };
  const allow = async (command: ChatCommand) => {
    setBusy(true);
    try {
      await onAllow(device, command.name);
      setCommands(await chatCommands(id.current));
    } catch (error) {
      say({ kind: 'failed', text: explain(error, language) });
    }
    setBusy(false);
    input.current?.focus();
  };
  const choose = (choice: Choice) => {
    input.current?.focus();
    setLast(choice);
    setWriting(choice.write ? choice.command : null);
    setText('');
    if (!choice.write) void send(choice.command, null);
  };
  const submit = () => {
    if (writing) {
      if (text.trim() && !locked) void send(writing, text.trim());
    } else if (text ? found[picked] : last) choose(text ? found[picked]! : last!);
  };
  const reason = (failure: ChatFailure) => reasonOf({ t, language }, failure, port !== null);

  return (
    <div className={cn('@container absolute inset-0 flex flex-col', !shown && 'invisible')} aria-hidden={!shown}>
      <div className="flex min-h-0 flex-1 flex-col @xl:flex-row">
        <div className="flex max-h-[45%] shrink-0 flex-col border-b @xl:max-h-none @xl:w-72 @xl:border-e @xl:border-b-0">
          <p className="caption shrink-0 px-4 pt-2.5 pb-1">{t('보낼 명령을 고르세요', 'Choose a command to send')}</p>
          <div role="listbox" aria-label={t('명령', 'Commands')} className="min-h-0 flex-1 overflow-y-auto px-2 pb-2">
            {found.slice(0, SHOWN).map((choice, index) => {
              const active = text && !writing ? index === picked : same(choice, last);
              return (
                <button
                  key={`${choice.write}${choice.command.name}`}
                  ref={active ? current : undefined}
                  role="option"
                  aria-selected={active}
                  disabled={busy}
                  title={[choice.command.address, choice.command.dataType, choice.command.description].filter(Boolean).join('  ')}
                  className={cn('flex h-8 w-full items-center gap-2 rounded-lg px-2 text-start text-[13px] outline-none hover:bg-foreground/6 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset', active && 'chosen')}
                  onClick={() => choose(choice)}
                >
                  {/* 두 낱말 가운데 긴 쪽에 폭을 맞춘다 */}
                  <span className={cn('grid min-w-10 shrink-0 text-xs font-medium whitespace-nowrap *:col-start-1 *:row-start-1', choice.write ? 'text-warning' : 'text-primary')}>
                    <span>{choice.write ? write : read}</span>
                    <span className="invisible" aria-hidden>{choice.write ? read : write}</span>
                  </span>
                  <span className="min-w-0 flex-1 truncate">{choice.command.name}</span>
                  {choice.write && choice.command.locked && <LockIcon className="size-3 shrink-0 text-muted-foreground" aria-label={t('읽기 전용', 'Read-only')} />}
                  <span className="digits shrink-0 text-xs text-muted-foreground">{choice.command.address}</span>
                </button>
              );
            })}
            {!found.length && !busy && <p className="px-2 py-2 text-xs text-muted-foreground">{t('맞는 명령이 없습니다', 'No matching command')}</p>}
            {!text && !!commands.length && (note || !choices.some(({ write }) => write)) && <p className="px-2 py-2 text-xs leading-[18px] text-muted-foreground">{note ?? t('읽기만 되는 서버입니다', 'This device is read-only')}</p>}
            {found.length > SHOWN && <p className="px-2 py-2 text-xs text-muted-foreground">{t('{0}개가 더 있습니다. 이름이나 주소로 찾으세요', '{0} more. Search by name or address', [found.length - SHOWN])}</p>}
          </div>
        </div>
        <ol className="flex min-h-0 min-w-0 flex-1 flex-col gap-2 overflow-y-auto px-4 py-3 text-[13px] leading-[1.5] select-text" aria-live="polite">
          {entries.map((entry, index) =>
            entry.kind === 'link' ? (
              <li key={index} className={cn('self-center text-center text-xs', entry.failure ? 'text-destructive' : 'text-muted-foreground')}>
                {entry.link.from ? (entry.link.from === entry.link.to ? t('{0} 포트를 열었습니다', 'Opened {0}', [entry.link.to]) : t('{0} 에서 {1} 로 접속했습니다', 'Connected from {0} to {1}', [entry.link.from, entry.link.to])) : entry.failure && (reason(entry.failure).includes(entry.link.to) ? reason(entry.failure) : `${reason(entry.failure)} (${entry.link.to})`)}
              </li>
            ) : entry.kind === 'sent' ? (
              <li key={index} className="ms-10 flex items-baseline gap-2 self-end rounded-xl rounded-ee-sm bg-(--primary-bottom) px-3 py-1.5 text-primary-foreground">
                <span className="font-medium break-all">{entry.name}</span>
                {entry.value === null ? read : <><span className="digits break-all">{entry.value}</span>{write}</>}
              </li>
            ) : entry.kind === 'reply' ? (
              <li key={index} className="me-10 flex max-w-full flex-col gap-1 self-start rounded-xl rounded-es-sm bg-foreground/7 px-3 py-2">
                {entry.reply.failure ? (
                  <span className="text-destructive">{reason(entry.reply.failure)}</span>
                ) : (
                  <span className="flex items-baseline gap-1.5">
                    <span className="digits text-base font-semibold break-all">{entry.reply.value}</span>
                    {entry.unit}
                    <span className="digits ms-2 text-xs text-muted-foreground">{entry.reply.tookMs.toFixed(1)} ms</span>
                  </span>
                )}
                {entry.reply.frames.map(([sent, received], at) => (
                  <span key={at} className="grid grid-cols-[auto_1fr] gap-x-2 text-[11px] leading-4 text-muted-foreground">
                    <span>{t('보냄', 'Sent')}</span>
                    <span dir="ltr" className="max-h-40 overflow-y-auto font-mono break-words whitespace-pre-wrap">{textOf(sent) || '-'}</span>
                    <span>{t('받음', 'Received')}</span>
                    <span dir="ltr" className="max-h-40 overflow-y-auto font-mono break-words whitespace-pre-wrap">{textOf(received) || '-'}</span>
                  </span>
                ))}
              </li>
            ) : (
              <li key={index} className="self-start break-words text-destructive">
                {entry.text}
              </li>
            ),
          )}
          <div ref={end} />
        </ol>
      </div>
      <form
        className="flex h-[60px] shrink-0 items-center gap-2 border-t ps-2.5 pe-4"
        onSubmit={(event) => {
          event.preventDefault();
          submit();
        }}
      >
        {writing && (
          <span className="flex h-8 max-w-[45%] shrink-0 items-center gap-1.5 rounded-lg bg-foreground/8 ps-3 pe-1 text-[13px]">
            <span className="shrink-0 text-xs font-medium text-warning">{write}</span>
            <span className="truncate">{writing.name}</span>
            <button type="button" className="rounded p-1 outline-none hover:bg-foreground/8 focus-visible:ring-2 focus-visible:ring-ring" aria-label={t('취소', 'Cancel')} onClick={() => { setWriting(null); setText(''); input.current?.focus(); }}>
              <XIcon className="size-3.5" aria-hidden />
            </button>
          </span>
        )}
        {writing && locked && (
          <span className="flex min-w-0 flex-1 items-center gap-2 text-[13px]">
            <span className="min-w-0 flex-1 truncate text-muted-foreground">{t('읽기 전용입니다. 허용하면 맵에 저장됩니다', 'Read-only. Allowing writes saves the map')}</span>
            <Button type="button" size="sm" disabled={busy} onClick={() => void allow(writing)}>
              {t('쓰기 허용', 'Allow writes')}
            </Button>
          </span>
        )}
        {writing?.dataType === 'bool' && !locked &&
          ['0', '1'].map((value) => (
            <Button key={value} type="button" size="sm" variant="outline" className="digits" disabled={busy} onClick={() => { input.current?.focus(); void send(writing, value); }}>
              {value}
            </Button>
          ))}
        <input
          ref={input}
          readOnly={!!locked}
          className={cn('h-8 min-w-0 flex-1 bg-transparent px-1.5 text-[13px] outline-none placeholder:text-muted-foreground', locked && 'sr-only')}
          aria-label={writing ? t('쓸 값', 'Value to write') : t('명령 찾기', 'Find a command')}
          placeholder={writing ? (writing.dataType === 'bool' ? t('쓸 값 (0 또는 1)', 'Value to write (0 or 1)') : t('쓸 값 ({0})', 'Value to write ({0})', [writing.dataType])) : t('명령 이름이나 주소로 찾기', 'Find a command by name or address')}
          value={text}
          onChange={(event) => {
            setText(event.target.value);
            setPicked(0);
          }}
          onKeyDown={(event) => {
            if (composing(event)) return event.key === 'Enter' ? event.preventDefault() : undefined;
            const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
            if (event.key === 'Escape' || (event.key === 'Backspace' && !text && writing)) {
              setWriting(null);
              setText('');
            } else if (step && !writing) {
              event.preventDefault();
              const count = Math.min(found.length, SHOWN);
              if (!count) return;
              if (text) return setPicked((picked) => (picked + step + count) % count);
              const at = found.findIndex((choice) => same(choice, last));
              setLast(found[at < 0 ? (step > 0 ? 0 : count - 1) : (at + step + count) % count]!);
            }
          }}
        />
        <Button type="submit" size="icon-sm" className={cn(locked && 'hidden')} disabled={busy || (writing ? !text.trim() : text ? !found.length : !last)} aria-label={t('보내기', 'Send')}>
          <ArrowUpIcon />
        </Button>
      </form>
    </div>
  );
}
