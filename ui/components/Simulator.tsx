'use client';

import { cn } from 'cn';
import { PlayIcon, SquareIcon, Trash2Icon } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { reasonOf } from '@/components/Chat';
import { Select } from '@/components/common';
import { Button } from '@/components/ui/button';
import { type ChatCommand, chatCommands, chatSend, closeChat, openChat } from '@/lib/api';
import { explain } from '@/lib/messages';
import { usePreferences } from '@/lib/preferences';

const EVERY = ['500', '1000', '5000', '10000'] as const;
type Every = (typeof EVERY)[number];

interface Read {
  value: string | null;
  tookMs: number;
  error: string | null;
}

/** 수집기처럼 서버에 접속해 맵의 모든 항목을 정한 간격마다 읽는 클라이언트. 쓰지는 않는다. */
export function Simulator({ device, port, name, shown, onLink, onRemove }: { device: string; /** 이쪽에서 쓸 직렬 포트. TCP 면 null */ port: string | null; name: string; shown: boolean; /** 접속할 때마다 이쪽 주소를 알린다 */ onLink: (from: string) => void; onRemove: () => void }) {
  const { t, language } = usePreferences();
  const [running, setRunning] = useState(true);
  const [every, setEvery] = useState<Every>('1000');
  const [commands, setCommands] = useState<ChatCommand[]>([]);
  const [reads, setReads] = useState<Record<string, Read>>({});
  const [rounds, setRounds] = useState(0);
  const [problem, setProblem] = useState<string | null>(null);
  const latest = useRef({ every, onLink, t, language });
  useEffect(() => {
    latest.current = { every, onLink, t, language };
  });

  useEffect(() => {
    if (!running) return;
    let stopped = false;
    let id = 0;
    let wake = () => {};
    const rest = (ms: number) =>
      new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, ms);
        wake = () => (clearTimeout(timer), resolve());
      });
    /** 한 바퀴를 다 읽었으면 true */
    const round = async () => {
      if (!id) {
        const opened = await openChat(device, port);
        id = opened.id;
        if (opened.link.from) latest.current.onLink(opened.link.from);
      }
      // 맵을 고쳐 저장하면 읽을 항목도 바뀐다
      const list = await chatCommands(id);
      if (stopped) return false;
      setCommands(list);
      for (const { name, readable } of list) {
        if (!readable) continue;
        const reply = await chatSend(id, name, null);
        if (stopped) return false;
        if (reply.link.from) latest.current.onLink(reply.link.from);
        const error = reply.failure && reasonOf(latest.current, reply.failure, port !== null);
        // 서버가 답하지 않으면 나머지도 같으므로 다음 차례에 다시 접속한다
        // 경보가 아직 없거나 질의 하나에 답하지 않거나 단위가 다른 것은 그 항목만의 일이다
        const quiet = reply.failure?.kind === 'refused' && /^(no alarm has|the device accepted|the meter counts)/.test(reply.failure.detail);
        if ((reply.failure?.kind === 'refused' && !quiet) || reply.failure?.kind === 'timeout') {
          setProblem(error);
          return false;
        }
        setProblem(null);
        setReads((reads) => ({ ...reads, [name]: { value: reply.value, tookMs: reply.tookMs, error } }));
      }
      return true;
    };
    void (async () => {
      while (!stopped) {
        const began = Date.now();
        try {
          if (await round()) setRounds((rounds) => rounds + 1);
        } catch (error) {
          if (!stopped) setProblem(explain(error, latest.current.language));
        }
        if (!stopped) await rest(Math.max(100, Number(latest.current.every) - (Date.now() - began)));
      }
      if (id) void closeChat(id);
    })();
    return () => {
      stopped = true;
      wake();
    };
  }, [device, port, running]);

  return (
    <div className={cn('absolute inset-0 flex flex-col', !shown && 'invisible')} aria-hidden={!shown}>
      <div className="flex min-h-12 shrink-0 flex-wrap items-center gap-2 border-b px-4 py-1.5">
        <Button size="sm" variant={running ? 'outline' : 'default'} onClick={() => setRunning(!running)}>
          {running ? <SquareIcon /> : <PlayIcon />}
          {running ? t('정지', 'Stop') : t('시작', 'Start')}
        </Button>
        <Select className="w-36 [&_select]:h-8" aria-label={t('읽는 간격', 'Read interval')} value={every} onChange={setEvery} options={EVERY.map((value) => ({ value, label: t('{0}초마다', 'Every {0} s', [Number(value) / 1000]) }))} />
        <span className="digits text-xs text-muted-foreground">{t('{0}번 읽음', 'Rounds read: {0}', [rounds])}</span>
        <Button size="sm" variant="ghost" className="ms-auto -me-2.5 text-muted-foreground hover:text-destructive" aria-label={t('{0} 삭제', 'Delete {0}', [name])} onClick={onRemove}>
          <Trash2Icon />
          {t('삭제', 'Delete')}
        </Button>
      </div>
      {problem && (
        <p role="status" className="shrink-0 border-b px-4 py-2 text-[13px] text-destructive">
          {problem}
        </p>
      )}
      <div className="min-h-0 flex-1 overflow-auto">
        <table className="w-full text-[13px]">
          <thead className="caption sticky top-0 bg-card text-start">
            <tr className="h-9 border-b [&>th]:px-4 [&>th]:text-start [&>th]:font-medium">
              <th>{t('주소', 'Address')}</th>
              <th>{t('이름', 'Name')}</th>
              <th className="!text-end">{t('읽은 값', 'Value read')}</th>
              <th className="!text-end">{t('응답 시간', 'Reply time')}</th>
            </tr>
          </thead>
          <tbody>
            {commands.map(({ name, address, unit, readable }) => {
              const read = reads[name];
              return (
                <tr key={name} className="h-9 border-b border-border/70 [&>td]:px-4">
                  <td className="digits text-muted-foreground">{address}</td>
                  <td className="font-medium">{name}</td>
                  <td className={cn('digits text-end', read?.error && 'text-destructive')}>{read?.error ?? (read?.value != null ? [read.value, unit].filter(Boolean).join(' ') : readable ? '–' : t('쓰기 전용', 'Write-only'))}</td>
                  <td className="digits text-end text-muted-foreground">{read && !read.error ? `${read.tookMs.toFixed(1)} ms` : '–'}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </div>
  );
}
