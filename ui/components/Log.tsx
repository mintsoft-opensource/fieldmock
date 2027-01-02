'use client';

import { cn } from 'cn';
import { useEffect, useRef, useState } from 'react';
import { useFaultNames } from '@/components/FaultButton';
import { Button } from '@/components/ui/button';
import { call } from '@/lib/api';
import { usePoll } from '@/lib/poll';
import { textOf } from '@/lib/chat';
import { usePreferences } from '@/lib/preferences';
import type { Device, Frame } from '@/lib/types';

const KEEP = 500;

/** 엔진의 통신 기록을 따라 읽는다 */
export function useFrames(total: number, on: boolean) {
  const [frames, setFrames] = useState<Frame[]>([]);
  const seen = useRef(0);
  const previous = useRef(total);
  useEffect(() => {
    // 엔진이 새로 시작하면 번호도 1부터 다시 센다
    if (total < previous.current) {
      seen.current = 0;
      setFrames([]);
    }
    previous.current = total;
  }, [total]);
  usePoll(
    async () => {
      const { frames: next } = await call<{ frames: Frame[] }>('get_frames', { after: seen.current, limit: KEEP });
      if (!next.length) return;
      seen.current = next.at(-1)!.seq;
      setFrames((frames) => [...frames, ...next].slice(-KEEP));
    },
    500,
    on,
  );
  return { list: frames, clear: () => setFrames([]) };
}

/** 이 서버가 받은 요청인가. 어느 서버의 것도 아닌 요청은 포트로 가린다 */
export const ofServer = (frame: Frame, { config }: Device) => (frame.device ? frame.device === config.id : frame.listener.endsWith(`:${config.port}`));

/** 요청 한 줄씩, 새것이 아래. 누르면 오간 바이트를 보인다. 위로 올려 보는 동안에는 따라가지 않는다. */
export function FrameRows({ frames, who }: { frames: Frame[]; /** 주소로 클라이언트 이름을 찾는다 */ who: (peer: string) => string }) {
  const { t } = usePreferences();
  const faults = useFaultNames();
  const [open, setOpen] = useState<number | null>(null);
  const rows = useRef<HTMLUListElement>(null);
  const follow = useRef(true);
  const last = frames.at(-1)?.seq;
  useEffect(() => {
    if (follow.current) rows.current?.scrollTo({ top: rows.current.scrollHeight });
  }, [last]);
  const exceptions: Record<number, string> = { 1: t('지원하지 않는 기능', 'unsupported function'), 2: t('없는 주소이거나 쓰기 금지', 'unknown or read-only address'), 3: t('잘못된 개수나 값', 'bad count or value'), 4: t('기기 고장', 'device failure'), 6: t('기기가 바쁨', 'device busy') };
  const result = (frame: Frame) => {
    if (frame.problem === 'unknownUnit') return t('유닛 {0} 인 서버가 없어 응답하지 않음', 'No device with unit {0}, so no reply', [frame.unit]);
    if (frame.problem === 'malformed') return t('프로토콜 형식에 맞지 않아 처리하지 않음', 'Does not follow the protocol, not handled');
    if (frame.fault) return t('장애: {0}', 'Fault: {0}', [faults[frame.fault]]);
    if (!frame.exception) return 'OK';
    return frame.protocol.startsWith('modbus') ? `${t('오류', 'Error')} ${String(frame.exception).padStart(2, '0')} ${exceptions[frame.exception] ?? ''}` : `${t('오류 응답', 'Error reply')} 0x${frame.exception.toString(16).toUpperCase().padStart(2, '0')}`;
  };
  return (
    <ul
      ref={rows}
      className="min-h-0 flex-1 overflow-auto text-[13px]"
      onScroll={({ currentTarget: list }) => {
        follow.current = list.scrollHeight - list.scrollTop - list.clientHeight < 40;
      }}
    >
      {frames.map((frame) => (
        <li key={frame.seq} className="border-b border-border/70">
          <button className="grid min-h-[30px] w-full grid-cols-[64px_minmax(84px,1fr)_minmax(96px,1fr)_minmax(84px,1.6fr)] items-center gap-3 px-4 text-start outline-none hover:bg-muted/60 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset" aria-expanded={open === frame.seq} onClick={() => setOpen(open === frame.seq ? null : frame.seq)}>
            <span className="font-mono text-xs leading-5 text-muted-foreground">{new Date(frame.time).toLocaleTimeString('en-GB')}</span>
            <span className="truncate" title={who(frame.peer)}>{who(frame.peer)}</span>
            <span className="truncate font-mono text-xs">{frame.summary}</span>
            <span className={cn('truncate', frame.fault ? 'font-medium text-warning' : frame.exception || frame.problem ? 'font-medium text-destructive' : 'text-muted-foreground')} title={result(frame)}>{result(frame)}</span>
          </button>
          {open === frame.seq && (
            <div className="bg-card px-4 py-2 font-mono text-xs leading-5 break-all text-muted-foreground select-text">
              <p>
                {frame.peer} → {frame.listener}
              </p>
              <p className="whitespace-pre-wrap">→ {textOf(frame.request)}</p>
              {frame.response && <p className="whitespace-pre-wrap">← {textOf(frame.response)}</p>}
            </div>
          )}
        </li>
      ))}
    </ul>
  );
}

/** 서버 하나가 주고받은 모든 통신. 응답하지 않은 요청도 보인다. */
export function Log({ title, who, server, total, fail }: { title: string; who: (peer: string) => string; server: Device; total: number; fail: (error: unknown) => void }) {
  const { t } = usePreferences();
  const [paused, setPaused] = useState(false);
  const { list, clear } = useFrames(total, !paused);
  const frames = list.filter((frame) => ofServer(frame, server));
  return (
    <>
      <div className="flex min-h-12 shrink-0 items-center gap-2 border-b px-4 py-1.5">
        <h2 className="me-auto text-[13px] font-semibold">{title}</h2>
        <Button size="sm" variant="outline" onClick={() => setPaused(!paused)}>
          {paused ? t('기록 계속', 'Resume') : t('기록 멈추기', 'Pause')}
        </Button>
        <Button size="sm" variant="ghost" className="-me-2.5" onClick={() => void call('clear_frames').then(clear, fail)}>
          {t('비우기', 'Clear')}
        </Button>
      </div>
      {frames.length === 0 ? (
        <p className="px-4 py-3 text-[13px] leading-5 text-muted-foreground">{t('아직 통신이 없습니다. 맵과 서버 화면의 현재값은 앱이 직접 보여 주는 것이라 통신이 아닙니다. 클라이언트가 접속해 값을 요청하면 여기에 쌓입니다.', 'No traffic yet. The live values in this app are shown directly, not over the network. Requests appear here when a client connects and asks for values.')}</p>
      ) : (
        <FrameRows frames={frames} who={who} />
      )}
    </>
  );
}
