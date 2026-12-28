'use client';

import { cn } from 'cn';
import { useState } from 'react';
import { Field, Note, Select } from '@/components/common';
import { Button } from '@/components/ui/button';
import { Switch } from '@/components/ui/switch';
import { Textarea } from '@/components/ui/textarea';
import { call } from '@/lib/api';
import { usePreferences } from '@/lib/preferences';
import { DEFAULT_PROTOCOL, useProtocols } from '@/lib/protocols';
import type { Cause, Report, ReportRow, Snapshot } from '@/lib/types';

type Translate = (ko: string, en: string) => string;

export function Compare({ snapshot, defaultReader, refresh, fail }: { snapshot: Snapshot | null; defaultReader: string | null; refresh: () => Promise<void>; fail: (error: unknown) => void }) {
  const { t } = usePreferences();
  const [mode, setMode] = useState<'map' | 'file'>('map');
  const [chosen, setChosen] = useState<string | null>(null);
  const [text, setText] = useState('');
  const [report, setReport] = useState<Report | null>(null);
  const [everything, setEverything] = useState(false);
  const [busy, setBusy] = useState(false);
  const running = snapshot?.devices.filter((device) => device.running) ?? [];
  const frozen = running.length > 0 && running.every((device) => device.frozen);
  const maps = snapshot?.maps ?? [];
  const reader = maps.find((map) => map.id === (chosen ?? defaultReader))?.id ?? maps[0]?.id ?? '';

  const root = (id: string): string => {
    let current = id;
    for (let hops = 0; hops < 50; hops++) {
      const base = maps.find((map) => map.id === current)?.base;
      if (!base) break;
      current = base;
    }
    return current;
  };
  // 관계없는 맵의 기기까지 읽으면 모두 '짝 없음'이 되므로 같은 기준 맵에서 나온 기기를 먼저 고른다
  const related = running.filter((device) => root(device.config.map) === root(reader));
  const targets = everything || !related.length ? running : related;

  const run = async () => {
    setBusy(true);
    try {
      setReport(await (mode === 'map' ? call<Report>('verify', { reader, devices: targets.map((device) => device.config.id) }) : call<Report>('compare_readings', { text })));
    } catch (error) {
      setReport(null);
      fail(error);
    } finally {
      setBusy(false);
    }
  };
  const protocols = useProtocols();
  // 내장 클라이언트가 없는 프로토콜은 값 저장소를 읽는 쪽 맵으로 해석한다
  const inferred = targets.some((device) => protocols.find((protocol) => protocol.id === (device.config.protocol ?? DEFAULT_PROTOCOL))?.verify === 'store');
  const chance = report?.devices.reduce((sum, device) => sum + device.coincidences, 0) ?? 0;
  const pass = report?.devices.filter((device) => device.passed).length ?? 0;

  return (
    <div className="flex flex-col gap-4 p-4">
      <div className="flex flex-wrap items-end gap-3">
        <Field label={t('무엇과 비교할까요', 'Compare with')} className="w-64">
          <Select
            value={mode}
            onChange={(value) => {
              setMode(value);
              setReport(null);
            }}
            options={[
              { value: 'map', label: t('이 맵으로 설정된 수집기', 'A collector set up with a map') },
              { value: 'file', label: t('실제 수집기가 읽은 값', 'Values from a real collector') },
            ]}
          />
        </Field>
        {mode === 'map' ? (
          <>
            <Field label={t('읽는 쪽 맵', "The collector's map")} className="w-64">
              <Select value={reader} onChange={setChosen} options={maps.map((map) => ({ value: map.id, label: map.name }))} />
            </Field>
            {related.length > 0 && related.length < running.length && (
              <label className="flex h-8 items-center gap-2 text-sm">
                <Switch checked={everything} onCheckedChange={setEverything} />
                {t('다른 맵의 기기도 읽기', 'Include devices with unrelated maps')}
              </label>
            )}
            <Button disabled={busy || !running.length || !reader} onClick={() => void run()}>
              {busy ? t('읽는 중', 'Reading') : t(`기기 ${targets.length}대 읽어 비교`, `Read ${targets.length} device(s)`)}
            </Button>
          </>
        ) : (
          <label className="flex h-8 items-center gap-2 text-sm">
            <Switch
              checked={frozen}
              disabled={!running.length}
              onCheckedChange={(on) =>
                void call(on ? 'freeze_values' : 'unfreeze_values')
                  .then(refresh)
                  .catch(fail)
              }
            />
            {t('모든 값 멈추기', 'Freeze all values')}
          </label>
        )}
      </div>
      {!running.length && <Note tone="info">{t('비교하려면 기기를 먼저 실행하세요.', 'Start a device first.')}</Note>}
      {mode === 'map' && inferred && (
        <p className="text-sm text-muted-foreground">
          {t('Modbus TCP 가 아닌 기기는 통신하지 않고 두 맵의 설정만 비교합니다. 통신 문제는 실제 수집기로 확인하세요.', 'Devices other than Modbus TCP are compared by their maps, without communicating. Use a real collector to check the communication itself.')}
        </p>
      )}
      {mode === 'file' && (
        <div className="flex max-w-3xl flex-col gap-2">
          <p className="text-sm text-muted-foreground">
            {t('값을 멈춘 뒤 수집기를 한 번 돌리고, 읽은 값을 붙여넣으세요. device 에는 기기 ID 나 이름을 씁니다.', 'Freeze the values, run your collector once, then paste what it read. Use the device id or name for device.')}
          </p>
          <Textarea className="min-h-32 font-mono text-[13px]" aria-label={t('읽은 값', 'Readings')} placeholder={`device,point,value\n${running[0]?.config.id ?? 'power-meter-1'},voltage,220.1`} value={text} onChange={(event) => setText(event.target.value)} />
          <Button className="self-start" disabled={busy || !text.trim() || !frozen} onClick={() => void run()}>
            {t('비교', 'Compare')}
          </Button>
        </div>
      )}

      {report && (
        <div className="flex flex-col gap-3" aria-live="polite">
          <h2 className="text-sm font-medium">
            {t(`기기 ${report.devices.length}대 중 ${pass}대가 모두 일치합니다`, `${pass} of ${report.devices.length} devices match completely`)}
          </h2>
          {chance > 0 && (
            <Note>
              {t(
                `설정이 다른데 지금 값만 우연히 같은 항목이 ${chance}개 있어 불일치로 봅니다. 값이 0 이면 값 생성을 설정한 뒤 다시 비교하세요.`,
                `${chance} point(s) are set up differently and only happen to have the same value now, so they count as differences. If the values are 0, add generated values and compare again.`,
              )}
            </Note>
          )}
          {report.devices.map((device) => (
            <details key={device.device} open={report.devices.length <= 3 || undefined} className="rounded-lg border">
              <summary className="flex cursor-pointer items-center gap-3 px-3 py-2 text-[13px]">
                <span className={cn('w-14 shrink-0 font-medium', device.passed ? 'text-success' : 'text-destructive')}>{device.passed ? t('일치', 'Match') : t('불일치', 'Differs')}</span>
                <span className="min-w-0 flex-1 truncate">{device.name}</span>
                {!device.passed && <span className="hidden truncate text-xs text-muted-foreground md:inline">{summary(device.rows, t)}</span>}
                <span className="shrink-0 font-mono text-xs text-muted-foreground">
                  {device.matched}/{device.total}
                </span>
              </summary>
              <div className="overflow-x-auto border-t">
                <table className="w-full text-left text-[13px]">
                  <thead className="text-xs text-muted-foreground">
                    <tr>
                      {[t('항목', 'Point'), t('결과', 'Result'), t('기기 값', 'Device value'), t('읽은 값', 'Read value'), t('원인', 'Cause')].map((label) => (
                        <th key={label} className="px-3 py-1 font-normal">
                          {label}
                        </th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {device.rows.map((row) => (
                      <tr key={row.point} className="border-t border-border/60">
                        <td className="px-3 py-1">{row.point}</td>
                        <td className={cn('px-3 py-1 whitespace-nowrap', row.status === 'match' ? (row.causes.length ? 'text-warning' : 'text-success') : 'text-destructive')}>{statusText(row, t)}</td>
                        <td className="px-3 py-1 font-mono">{row.expected}</td>
                        <td className="px-3 py-1 font-mono">{row.actual}</td>
                        <td className="px-3 py-1">{causeText(row, t)}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </details>
          ))}
        </div>
      )}
    </div>
  );
}

const kindName = (kind: string, t: Translate) =>
  ({ area: t('영역', 'area'), address: t('주소', 'address'), type: t('타입', 'type'), order: t('순서', 'order'), scale: t('배율', 'scale'), offset: t('오프셋', 'offset'), byte: t('바이트 위치', 'byte') })[kind] ?? kind;

function statusText(row: ReportRow, t: Translate): string {
  if (row.status === 'match' && row.causes.length) return t('우연히 같음', 'Same by chance');
  return { match: t('일치', 'Match'), mismatch: t('값이 다름', 'Wrong value'), exception: t('오류 응답', 'Error reply'), timeout: t('응답 없음', 'No reply'), unpaired: t('짝 없음', 'Unpaired') }[row.status];
}

function causeText(row: ReportRow, t: Translate): string {
  if (row.detail === 'missingInDevice') return t('기기 맵에 없는 항목', 'Not in the device map');
  if (row.detail === 'missingInReader') return t('읽는 쪽에 없는 항목', 'Not read by the collector');
  const one = (cause: Cause) => t(`${kindName(cause.kind, t)}: 읽는 쪽 ${cause.reader}, 기기 ${cause.device}`, `${cause.kind}: collector ${cause.reader}, device ${cause.device}`);
  const causes = row.causes.map(one).join(' · ');
  if (causes) return row.certain ? causes : t(`추정 — ${causes}`, `Likely ${causes}`);
  return row.status === 'mismatch' ? t('원인을 찾지 못했습니다', 'No cause found') : (row.detail ?? '');
}

function summary(rows: ReportRow[], t: Translate): string {
  const kinds = new Set(rows.flatMap((row) => row.causes.map((cause) => cause.kind)));
  return [...kinds].map((kind) => kindName(kind, t)).join(', ');
}
