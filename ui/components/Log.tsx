'use client';

import { cn } from 'cn';
import { useEffect, useRef, useState } from 'react';
import { Select } from '@/components/common';
import { Button } from '@/components/ui/button';
import { call } from '@/lib/api';
import { usePoll } from '@/lib/poll';
import { usePreferences } from '@/lib/preferences';
import type { Device, Frame } from '@/lib/types';

const KEEP = 500;

/** 기기와 비교 화면 아래에 여는 통신 기록 */
export function Log({ devices, total, device, onDevice: setDevice, onClose, fail }: { devices: Device[]; total: number; device: string; onDevice: (device: string) => void; onClose: () => void; fail: (error: unknown) => void }) {
  const { t } = usePreferences();
  const [frames, setFrames] = useState<Frame[]>([]);
  const [paused, setPaused] = useState(false);
  const [open, setOpen] = useState<number | null>(null);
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
      setFrames((frames) => [...next.toReversed(), ...frames].slice(0, KEEP));
    },
    500,
    !paused,
  );
  const shown = device === '?' ? frames.filter((frame) => frame.problem) : device ? frames.filter((frame) => frame.device === device) : frames;
  const exceptions: Record<number, string> = { 1: t('지원하지 않는 기능', 'unsupported function'), 2: t('없는 주소이거나 쓰기 금지', 'unknown or read-only address'), 3: t('잘못된 개수나 값', 'bad count or value') };
  const result = (frame: Frame) => {
    if (frame.problem === 'unknownUnit') return t(`유닛 ${frame.unit} 인 기기가 없어 응답하지 않음`, `No device with unit ${frame.unit}, so no reply`);
    if (frame.problem === 'malformed') return t('프로토콜 형식에 맞지 않아 처리하지 않음', 'Does not follow the protocol, not handled');
    if (!frame.exception) return 'OK';
    return frame.protocol.startsWith('modbus') ? `${t('오류', 'Error')} ${String(frame.exception).padStart(2, '0')} ${exceptions[frame.exception] ?? ''}` : `${t('오류 응답', 'Error reply')} 0x${frame.exception.toString(16).toUpperCase().padStart(2, '0')}`;
  };
  return (
    <section className="flex h-36 shrink-0 flex-col border-t bg-card min-[1100px]:h-60" aria-label={t('통신', 'Traffic')}>
      <div className="flex min-h-10 items-center gap-2 border-b px-3">
        <h2 className="text-sm font-semibold">{t('통신', 'Traffic')}</h2>
        <Select
          className="w-56"
          aria-label={t('기기', 'Device')}
          value={device}
          onChange={setDevice}
          options={[{ value: '', label: t('모든 기기', 'All devices') }, { value: '?', label: t('응답하지 않은 요청', 'Requests without a reply') }, ...devices.map(({ config }) => ({ value: config.id, label: config.name }))]}
        />
        <Button size="sm" variant="outline" onClick={() => setPaused(!paused)}>
          {paused ? t('기록 계속', 'Resume') : t('기록 멈추기', 'Pause')}
        </Button>
        <Button size="sm" variant="ghost" onClick={() => void call('clear_frames').then(() => setFrames([]), fail)}>
          {t('비우기', 'Clear')}
        </Button>
        <Button size="sm" variant="ghost" className="ml-auto" onClick={onClose}>
          {t('접기', 'Close')}
        </Button>
      </div>
      {shown.length === 0 ? (
        <p className="p-3 text-[13px] text-muted-foreground">{t('아직 요청이 없습니다. 수집기가 접속하면 요청과 응답이 여기에 보입니다.', 'No requests yet. Requests and replies appear here when a collector connects.')}</p>
      ) : (
        <ul className="min-h-0 flex-1 overflow-auto text-[13px]">
          {shown.map((frame) => (
            <li key={frame.seq} className="border-b border-border/60">
              <button className="grid w-full grid-cols-[96px_minmax(120px,1fr)_minmax(150px,1fr)_minmax(200px,1.6fr)] min-h-[30px] items-center gap-3 px-3 text-left outline-none hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset" aria-expanded={open === frame.seq} onClick={() => setOpen(open === frame.seq ? null : frame.seq)}>
                <span className="font-mono text-xs leading-5 text-muted-foreground">{new Date(frame.time).toLocaleTimeString('en-GB')}</span>
                <span className="truncate">{devices.find(({ config }) => config.id === frame.device)?.config.name ?? frame.device ?? `unit ${frame.unit}`}</span>
                <span className="truncate font-mono">{frame.summary}</span>
                <span className={cn('truncate', frame.exception || frame.problem ? 'text-destructive' : 'text-muted-foreground')}>{result(frame)}</span>
              </button>
              {open === frame.seq && (
                <div className="px-3 pb-2 font-mono text-xs break-all text-muted-foreground select-text">
                  <p>
                    {frame.peer} → {frame.listener}
                  </p>
                  <p>→ {frame.request}</p>
                  {frame.response && <p>← {frame.response}</p>}
                </div>
              )}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
