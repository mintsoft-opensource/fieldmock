'use client';

import { cn } from 'cn';
import { TriangleAlertIcon } from 'lucide-react';
import { CommitInput, Field, Select } from '@/components/common';
import { Button } from '@/components/ui/button';
import { Popover, PopoverContent, PopoverDescription, PopoverTitle, PopoverTrigger } from '@/components/ui/popover';
import { call } from '@/lib/api';
import { usePreferences } from '@/lib/preferences';
import type { Device, Fault, FaultKind } from '@/lib/types';

const PLAIN: Omit<Fault, 'kind'> = { seconds: 3, code: 4, percent: 100, scope: 'both' };

export function useFaultNames(): Record<FaultKind, string> {
  const { t } = usePreferences();
  return { delay: t('늦은 응답', 'Late reply'), silent: t('응답 없음', 'No reply'), refuse: t('오류 응답', 'Error reply'), close: t('연결 끊기', 'Connection dropped') };
}

/** 실행 중인 서버에 일부러 장애를 낸다. 고르면 바로 적용되고 파일에는 남지 않는다 */
export function FaultButton({ device, refresh, fail }: { device: Device; refresh: () => Promise<void>; fail: (error: unknown) => void }) {
  const { t } = usePreferences();
  const names = useFaultNames();
  const { fault, faults, config } = device;
  const set = (next: Fault | null) => void call('set_fault', { device: config.id, fault: next }).catch(fail).then(refresh);
  const change = (fields: Partial<Fault>) => fault && set({ ...fault, ...fields });
  const number = (text: string, low: number, high: number, save: (value: number) => void) => {
    const value = Number(text);
    if (!text.trim() || !(value >= low && value <= high)) return false;
    save(value);
  };
  // 스스로 값을 내보내는 기기에는 읽기와 쓰기의 구분이 없다
  const answers = faults.includes('delay');
  const field = 'h-9 w-full rounded-lg border border-input bg-field px-2.5 text-[13px]';

  return (
    <Popover>
      <PopoverTrigger
        render={
          <Button size="sm" variant="outline" disabled={!device.running} aria-label={fault ? t('장애: {0}', 'Fault: {0}', [names[fault.kind]]) : undefined} className={cn(fault && 'border-warning/40 bg-warning/10 text-warning hover:bg-warning/15 hover:text-warning')}>
            <TriangleAlertIcon />
            {fault ? names[fault.kind] : t('장애', 'Faults')}
          </Button>
        }
      />
      <PopoverContent>
        <div className="border-b px-4 py-3">
          <PopoverTitle className="text-[13px] font-semibold">{t('장애 재현', 'Simulate a fault')}</PopoverTitle>
          <PopoverDescription className="mt-1 text-xs leading-[1.5] text-muted-foreground">{t('접속한 프로그램이 장애를 견디는지 봅니다. 서버를 멈추면 사라집니다.', 'See how the connected software copes. Stopping the device clears it.')}</PopoverDescription>
        </div>
        <div className="flex flex-col gap-0.5 p-2" role="radiogroup" aria-label={t('장애 재현', 'Simulate a fault')}>
          {[null, ...faults].map((kind) => {
            const on = (fault?.kind ?? null) === kind;
            return (
              <button
                key={kind ?? 'none'}
                role="radio"
                aria-checked={on}
                className={cn('flex h-9 items-center gap-2.5 rounded-lg px-2.5 text-start text-[13px] outline-none hover:bg-foreground/6 focus-visible:ring-2 focus-visible:ring-ring', on && 'chosen font-medium')}
                onClick={() => !on && set(kind && { ...PLAIN, ...fault, kind })}
              >
                <span className={cn('grid size-4 shrink-0 place-items-center rounded-full border', on ? 'border-primary' : 'border-muted-foreground/50')} aria-hidden>
                  {on && <span className="size-2 rounded-full bg-primary" />}
                </span>
                {kind ? names[kind] : t('장애 없음', 'No fault')}
              </button>
            );
          })}
        </div>
        {fault && (
          <div className="grid grid-cols-2 gap-3 border-t px-4 py-3">
            {fault.kind === 'delay' && (
              <Field label={t('늦추는 시간(초)', 'Delay (s)')}>
                <CommitInput className={field} inputMode="decimal" value={String(fault.seconds)} onCommit={(text) => number(text, 0.1, 60, (seconds) => change({ seconds }))} />
              </Field>
            )}
            {fault.kind === 'refuse' && config.protocol?.startsWith('modbus') !== false && (
              <Field className="col-span-2" label={t('오류 코드', 'Error code')}>
                <Select
                  value={String(fault.code)}
                  onChange={(code) => change({ code: Number(code) })}
                  options={[
                    { value: '4', label: `04 ${t('기기 고장', 'device failure')}` },
                    { value: '6', label: `06 ${t('기기가 바쁨', 'device busy')}` },
                    { value: '2', label: `02 ${t('없는 주소이거나 쓰기 금지', 'unknown or read-only address')}` },
                    ...([2, 4, 6].includes(fault.code) ? [] : [{ value: String(fault.code), label: String(fault.code).padStart(2, '0') }]),
                  ]}
                />
              </Field>
            )}
            <Field label={t('요청 중 비율(%)', 'Share of requests (%)')}>
              <CommitInput className={field} inputMode="numeric" value={String(fault.percent)} onCommit={(text) => number(text, 1, 100, (percent) => change({ percent: Math.round(percent) }))} />
            </Field>
            {answers && (
              <Field label={t('대상', 'Applies to')}>
                <Select
                  value={fault.scope}
                  onChange={(scope) => change({ scope })}
                  options={[
                    { value: 'both', label: t('읽기와 쓰기', 'Reads and writes') },
                    { value: 'read', label: t('읽기만', 'Reads only') },
                    { value: 'write', label: t('쓰기만', 'Writes only') },
                  ]}
                />
              </Field>
            )}
          </div>
        )}
      </PopoverContent>
    </Popover>
  );
}
