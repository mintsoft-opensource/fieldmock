'use client';

import { cn } from 'cn';
import { CheckIcon, LoaderCircleIcon, PaperclipIcon, SparklesIcon, SquareIcon, TriangleAlertIcon, XIcon } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';
import { Select } from '@/components/common';
import { Button } from '@/components/ui/button';
import { aiAnswer, type AiCli, type AiEvent, aiSend, aiStop, type Choice, chooseFiles, watchDrops } from '@/lib/api';
import { LANGUAGES } from '@/lib/i18n';
import { composing } from '@/lib/keys';
import { explain } from '@/lib/messages';
import { usePreferences } from '@/lib/preferences';
import type { MapSummary } from '@/lib/types';

type Entry = { kind: 'user' | 'text' | 'chunk' | 'failed' | 'note'; text: string } | { kind: 'ask'; id: string; title: string; details: string; options: Choice[]; answer?: string } | { kind: 'step'; id: string; tool: string; state: 'running' | 'done' | 'failed' };

/** FieldMock 도구만 쓰도록 묶어서 부르는 CLI */
const DIRECT = ['claude', 'codex'];

export function apply(entries: Entry[], event: AiEvent): Entry[] {
  if (event.kind === 'text' || event.kind === 'failed') return event.text.trim() ? [...entries, { kind: event.kind, text: event.text.trim() }] : entries;
  if (event.kind === 'chunk') {
    const last = entries.at(-1);
    return last?.kind === 'chunk' ? [...entries.slice(0, -1), { ...last, text: last.text + event.text }] : event.text.trim() ? [...entries, { kind: 'chunk', text: event.text.trimStart() }] : entries;
  }
  if (event.kind === 'ask') return [...entries, event];
  if (event.kind === 'step') return [...entries, { kind: 'step', id: event.id, tool: event.tool, state: 'running' }];
  // 차례마다 번호를 다시 세는 CLI 가 있어 지난 차례의 단계는 건드리지 않는다
  if (event.kind === 'stepDone') return entries.map((entry) => (entry.kind === 'step' && entry.id === event.id && entry.state === 'running' ? { ...entry, state: event.failed ? 'failed' : 'done' } : entry));
  return entries;
}

/** 이 컴퓨터에 설치된 AI CLI 를 바로 불러 일을 시킨다. MCP 등록이 필요 없다. */
export function Assistant({ open, map, clis, onOpen, onClose, onClis, refresh }: { open: boolean; map: MapSummary | null; clis: AiCli[] | null; onOpen: () => void; onClose: () => void; onClis: () => void; refresh: () => Promise<void> }) {
  const { t, language } = usePreferences();
  const [wanted, setWanted] = useState(() => localStorage.getItem('assistant'));
  const usable = clis?.filter((cli) => cli.installed) ?? [];
  const cli = usable.find(({ id }) => id === wanted) ?? usable[0];
  const [login, setLogin] = useState<{ reason: string; methods: Choice[]; prompt: string; files: string[] } | null>(null);
  const [session, setSession] = useState<string | null>(null);
  const [entries, setEntries] = useState<Entry[]>([]);
  const [text, setText] = useState('');
  const [files, setFiles] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  /** 창 위로 파일을 끌어 온 상태 */
  const [over, setOver] = useState(false);
  const end = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    if (open) input.current?.focus();
  }, [open]);
  useEffect(() => {
    end.current?.scrollIntoView({ block: 'end' });
  }, [entries, busy, login]);
  useEffect(() => () => void aiStop().catch(() => {}), []);

  const attach = useCallback((more: string[]) => setFiles((files) => [...new Set([...files, ...more])]), []);
  useEffect(() => {
    // 창이 떠 있으면 그 뒤에 붙은 것을 알 수 없다
    const covered = () => !!document.querySelector('[role=dialog],[role=alertdialog]');
    const watching = watchDrops(
      (over) => setOver(over && !covered()),
      (files) => {
        if (covered()) return;
        onOpen();
        attach(files);
        input.current?.focus();
      },
    );
    return () => void watching.then((stop) => stop(), () => {});
  }, [attach, onOpen]);

  const say = (entry: Entry) => setEntries((entries) => [...entries, entry]);
  const send = async () => {
    const wish = text.trim();
    if (!wish || busy || !cli) return;
    const names = files.map((file) => file.split(/[\\/]/).at(-1)).join(', ');
    say({ kind: 'user', text: names ? `${wish}\n${names}` : wish });
    setText('');
    setFiles([]);
    const context = `[FieldMock app. Use the fieldmock tools.${map ? ` The user is looking at the map "${map.id}".` : ''} Answer briefly, in the language of the user (app language: ${LANGUAGES[language]}), as plain text without Markdown.]`;
    await ask(cli, `${context}\n\n${wish}`, files, localStorage.getItem(`login:${cli.id}`));
  };
  const ask = async ({ id }: AiCli, prompt: string, files: string[], method: string | null) => {
    setBusy(true);
    setLogin(null);
    try {
      await aiSend({ tool: id, prompt, session, login: method, files }, (event) => {
        if (event.kind === 'session') {
          // 끝난 CLI 를 새로 띄우면 위의 대화를 알지 못한다
          if (session && session !== event.id && !DIRECT.includes(id)) say({ kind: 'note', text: t('CLI 가 끝나 새 대화로 이어집니다. 위의 대화는 기억하지 못합니다', 'The CLI had stopped, so this is a new conversation. It does not remember the messages above') });
          setSession(event.id);
          if (method) localStorage.setItem(`login:${id}`, method);
        } else if (event.kind === 'login') {
          // 저장해 둔 로그인 방법이 더는 통하지 않으면 다시 고르게 한다
          localStorage.removeItem(`login:${id}`);
          setLogin({ ...event, prompt, files });
        }
        else setEntries((entries) => apply(entries, event));
      });
    } catch (error) {
      say({ kind: 'failed', text: explain(error, language) });
    }
    // 멈추면 끝났다는 소식 없이 남는 단계와 물음이 있다
    setEntries((entries) => entries.map((entry) => (entry.kind === 'step' && entry.state === 'running' ? { ...entry, state: 'failed' } : entry.kind === 'ask' ? { ...entry, answer: entry.answer ?? '' } : entry)));
    setBusy(false);
    await refresh();
  };
  const answer = (id: string, option: Choice | null) => {
    void aiAnswer(id, option?.id ?? null);
    setEntries((entries) => entries.map((entry) => (entry.kind === 'ask' && entry.id === id && entry.answer === undefined ? { ...entry, answer: option?.name ?? '' } : entry)));
  };
  const restart = (next: string) => {
    setWanted(next);
    localStorage.setItem('assistant', next);
    setSession(null);
    setLogin(null);
    setEntries([]);
  };

  const examples = [
    t('첨부한 규격서로 맵을 만들고 서버로 띄워 줘', 'Create a map from the attached datasheet and start a device'),
    t('이 맵에서 주소가 1 밀린 복제본과 CDAB 순서 복제본을 만들어 줘', 'Create a variant of this map shifted by one address and one in CDAB order'),
    t('실행 중인 서버를 이 맵으로 읽고 값이 다른 이유를 알려 줘', 'Read the running devices with this map and tell me why values differ'),
  ];

  return (
    <>
      {over && (
        <div className="pointer-events-none fixed inset-0 z-50 flex items-center justify-center bg-background/80 p-6">
          <div className="flex max-w-md flex-col items-center gap-2 rounded-xl border-2 border-dashed border-primary bg-popover px-10 py-8 text-center">
            <PaperclipIcon className="size-6 text-primary" aria-hidden />
            <p className="text-[15px] font-semibold">{t('여기에 놓으면 AI에게 첨부합니다', 'Drop to attach for the AI')}</p>
            <p className="text-xs leading-[1.6] text-muted-foreground">{t('PDF, 이미지, 엑셀, 워드, 텍스트, 폴더를 넣을 수 있고 zip 은 풀어서 넘깁니다', 'PDF, images, Excel, Word, text and folders. Zip files are unpacked')}</p>
          </div>
        </div>
      )}
      <aside className={cn('panel my-3 me-4 flex w-[336px] shrink-0 flex-col', !open && 'hidden')} aria-label={t('AI에게 맡기기', 'Ask AI')}>
        <div data-tauri-drag-region className="flex h-12 shrink-0 items-center gap-1 border-b ps-4 pe-2.5">
          <SparklesIcon className="size-3.5 shrink-0 text-primary" aria-hidden />
          <h2 data-tauri-drag-region className="ms-1 min-w-0 flex-1 truncate text-[13px] font-semibold">{t('AI에게 맡기기', 'Ask AI')}</h2>
          {!!entries.length && cli && (
            <Button size="sm" variant="ghost" disabled={busy} onClick={() => restart(cli.id)}>
              {t('새 대화', 'New chat')}
            </Button>
          )}
          <Button size="icon-sm" variant="ghost" className="text-muted-foreground" aria-label={t('닫기', 'Close')} onClick={onClose}>
            <XIcon />
          </Button>
        </div>

        {clis && !cli ? (
          <div className="flex flex-col items-start gap-3 p-4 text-[13px] leading-[1.55]">
            <p className="font-semibold">{t('AI CLI 가 필요합니다', 'An AI CLI is needed')}</p>
            <p className="text-muted-foreground">{t('쓰는 AI CLI 를 설치하고 터미널에서 한 번 로그인하면 여기서 바로 쓸 수 있습니다. 목록에 없는 CLI 는 직접 등록할 수 있습니다.', 'Install the AI CLI you use and sign in once in a terminal. Then you can use it here. You can also add a CLI that is not on the list.')}</p>
            <Button size="sm" onClick={onClis}>
              {t('AI CLI 보기', 'See AI CLIs')}
            </Button>
          </div>
        ) : (
          <>
            <div className="min-h-0 flex-1 overflow-y-auto px-4 py-4" aria-live="polite">
              {!entries.length && (
                <div className="flex flex-col gap-2 text-[13px] leading-[1.55]">
                  <p className="mb-2 text-xs leading-[1.6] text-muted-foreground">{t('이 컴퓨터의 {0} 를 바로 부릅니다. 맵과 서버를 만들고 고치지만 삭제는 하지 못합니다. 입력한 내용과 첨부 파일, 맵의 내용은 그 AI 서비스로 전송됩니다.', 'Runs {0} on this computer. It can create and change maps and devices but not delete them. What you type, attached files and map contents are sent to that AI service.', [cli?.name])}</p>
                  {cli && !DIRECT.includes(cli.id) && <p className="mb-2 text-xs leading-[1.6] text-muted-foreground">{t('이 CLI 는 자기 설정에 따라 FieldMock 밖의 도구도 쓸 수 있습니다. 허락을 구하면 여기서 묻습니다.', 'Depending on its own settings, this CLI can also use tools outside FieldMock. When it asks for permission, you decide here.')}</p>}
                  {examples.map((example) => (
                    <button key={example} className="inset-box px-3.5 py-2.5 text-start outline-none hover:border-input hover:bg-foreground/5 focus-visible:ring-2 focus-visible:ring-ring" onClick={() => { setText(example); input.current?.focus(); }}>
                      {example}
                    </button>
                  ))}
                </div>
              )}
              <ol className="flex flex-col gap-2.5 text-[13px] leading-[1.55] select-text">
                {entries.map((entry, index) =>
                  entry.kind === 'step' ? (
                    <li key={index} className="flex items-center gap-2 text-xs text-muted-foreground">
                      {entry.state === 'running' ? <LoaderCircleIcon className="size-3.5 motion-safe:animate-spin" aria-label={t('실행 중', 'Running')} /> : entry.state === 'done' ? <CheckIcon className="size-3.5 text-success" aria-hidden /> : <TriangleAlertIcon className="size-3.5 text-warning" aria-label={t('실패', 'Failed')} />}
                      <span className="font-mono">{entry.tool}</span>
                    </li>
                  ) : entry.kind === 'ask' ? (
                    <li key={index} className="inset-box flex flex-col gap-2 px-3 py-2.5">
                      <p className="font-medium break-words">{t('허락이 필요합니다: {0}', 'Permission needed: {0}', [entry.title])}</p>
                      {entry.details && <pre className="max-h-28 overflow-auto font-mono text-[11px] leading-4 break-all whitespace-pre-wrap text-muted-foreground">{entry.details}</pre>}
                      {entry.answer === undefined ? (
                        <div className="flex flex-wrap gap-1.5">
                          {entry.options.map((option) => (
                            <Button key={option.id} size="xs" variant="outline" className="h-auto min-h-6 py-1 text-start whitespace-normal" onClick={() => answer(entry.id, option)}>
                              {option.name}
                            </Button>
                          ))}
                          {!entry.options.length && (
                            <Button size="xs" variant="outline" onClick={() => answer(entry.id, null)}>
                              {t('거부', 'Refused')}
                            </Button>
                          )}
                        </div>
                      ) : (
                        <p className="text-xs text-muted-foreground">{entry.answer || t('답하지 않음', 'Not answered')}</p>
                      )}
                    </li>
                  ) : (
                    <li key={index} className={cn('break-words whitespace-pre-wrap', entry.kind === 'user' && 'ms-8 self-end rounded-xl rounded-ee-sm bg-(--primary-bottom) px-3 py-2 text-primary-foreground', entry.kind === 'failed' && 'text-destructive', entry.kind === 'note' && 'text-xs text-muted-foreground')}>
                      {entry.text}
                    </li>
                  ),
                )}
                {busy && <li className="text-xs text-muted-foreground">{t('일하는 중', 'Working')}</li>}
              </ol>
              {login && cli && (
                <div className="inset-box mt-3 flex flex-col items-start gap-2 px-3 py-2.5 text-[13px] leading-[1.55]">
                  <p className="font-medium">{t('{0} 에 로그인해야 합니다', '{0} needs you to sign in', [cli.name])}</p>
                  {login.reason && <p className="text-xs break-words whitespace-pre-wrap text-muted-foreground select-text">{login.reason}</p>}
                  <p className="text-xs text-muted-foreground">{t('이 컴퓨터의 터미널에서 {0} 을(를) 실행해 로그인한 뒤 다시 시도하세요.', 'Run {0} in a terminal on this computer to sign in, then try again.', [cli.custom?.name ?? cli.id])}</p>
                  <div className="flex flex-wrap gap-1.5">
                    {login.methods.map((method) => (
                      <Button key={method.id} size="xs" variant="outline" className="h-auto min-h-6 py-1 text-start whitespace-normal" onClick={() => void ask(cli, login.prompt, login.files, method.id)}>
                        {method.name}
                      </Button>
                    ))}
                    <Button size="xs" variant="ghost" onClick={() => void ask(cli, login.prompt, login.files, null)}>
                      {t('다시 시도', 'Try again')}
                    </Button>
                  </div>
                </div>
              )}
              <div ref={end} />
            </div>
            <form
              className="flex shrink-0 flex-col gap-2 border-t p-3"
              onSubmit={(event) => {
                event.preventDefault();
                void send();
              }}
            >
              {files.map((file) => (
                <span key={file} className="flex items-center gap-1.5 text-xs text-muted-foreground">
                  <PaperclipIcon className="size-3.5 shrink-0" aria-hidden />
                  <span className="min-w-0 flex-1 truncate">{file.split(/[\\/]/).at(-1)}</span>
                  <Button type="button" size="icon-xs" variant="ghost" aria-label={t('첨부 빼기', 'Remove attachment')} onClick={() => setFiles(files.filter((other) => other !== file))}>
                    <XIcon />
                  </Button>
                </span>
              ))}
              <textarea
                ref={input}
                rows={3}
                className="w-full resize-none rounded-lg border border-input bg-field px-3 py-2 text-[13px] leading-5 shadow-[inset_0_1px_1px_rgb(15_23_40/0.04)] outline-none placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/20"
                aria-label={t('시킬 일', 'What to do')}
                placeholder={t('시킬 일을 적으세요', 'Describe what to do')}
                value={text}
                onChange={(event) => setText(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key !== 'Enter' || event.shiftKey || composing(event)) return;
                  event.preventDefault();
                  void send();
                }}
              />
              <div className="flex items-center gap-1.5">
                <Button type="button" size="icon-sm" variant="ghost" aria-label={t('파일 첨부', 'Attach files')} title={t('파일 첨부', 'Attach files')} onClick={() => void chooseFiles().then(attach, (error) => say({ kind: 'failed', text: explain(error, language) }))}>
                  <PaperclipIcon />
                </Button>
                <Select className="w-32 [&_select]:h-8" aria-label={t('쓸 AI', 'AI to use')} disabled={busy || !cli} value={cli?.id ?? ''} onChange={(id) => (id === '+' ? onClis() : restart(id))} options={[...usable.map(({ id, name }) => ({ value: id, label: name })), { value: '+', label: t('CLI 추가·관리', 'Add or manage CLIs') }]} />
                {busy ? (
                  <Button type="button" size="sm" variant="outline" className="ms-auto" onClick={() => void aiStop()}>
                    <SquareIcon />
                    {t('멈추기', 'Stop')}
                  </Button>
                ) : (
                  <Button type="submit" size="sm" className="ms-auto" disabled={!text.trim() || !cli}>
                    {t('보내기', 'Send')}
                  </Button>
                )}
              </div>
            </form>
          </>
        )}
      </aside>
    </>
  );
}
