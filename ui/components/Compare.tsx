'use client';

import { cn } from 'cn';
import { CheckIcon, XIcon } from 'lucide-react';
import { useState } from 'react';
import { Empty, Field, Note, Select } from '@/components/common';
import { Button } from '@/components/ui/button';
import { Switch } from '@/components/ui/switch';
import { Textarea } from '@/components/ui/textarea';
import { causeSides } from '@/lib/address';
import { call } from '@/lib/api';
import { protocolOf, revisionOf, rootOf } from '@/lib/devices';
import { usePreferences } from '@/lib/preferences';
import { familyOf, useProtocols } from '@/lib/protocols';
import type { BaseMap, Cause, MapDetails, Report, ReportRow, Snapshot } from '@/lib/types';

type Translate = (ko: string, en: string) => string;
/** wire: 요청을 보내 읽음, store: 두 맵만 비교, file: 수집기가 읽은 값 */
type Way = 'wire' | 'store' | 'file';

interface Result {
  report: Report;
  /** 실행할 때의 조건. 화면의 조건과 다르면 이전 결과로 표시한다 */
  key: string;
  label: string;
  time: string;
  ways: Record<string, Way>;
  /** 읽는 쪽 맵. 주소를 이 맵의 표기로 보여 준다 */
  map: BaseMap | null;
}

export function Compare({
  snapshot,
  reader,
  onReader,
  targets: chosen,
  onTargets,
  mode,
  onMode: setMode,
  refresh,
  fail,
  onDevice,
}: {
  snapshot: Snapshot | null;
  reader: string;
  onReader: (id: string) => void;
  /** null 이면 읽는 쪽 맵과 그 변형의 기기 전부 */
  targets: string[] | null;
  onTargets: (ids: string[] | null) => void;
  mode: 'map' | 'file';
  onMode: (mode: 'map' | 'file') => void;
  refresh: () => Promise<void>;
  fail: (error: unknown) => void;
  onDevice: (id: string) => void;
}) {
  const { t } = usePreferences();
  const protocols = useProtocols();
  const [text, setText] = useState('');
  const [result, setResult] = useState<Result | null>(null);
  const [all, setAll] = useState(false);
  const [busy, setBusy] = useState(false);
  const maps = snapshot?.maps ?? [];
  const map = maps.find((map) => map.id === reader);
  const running = snapshot?.devices.filter((device) => device.running) ?? [];
  const frozen = running.length > 0 && running.every((device) => device.frozen);
  // 주소 체계가 다른 기기는 같은 맵으로 읽을 수 없다
  const readable = running.filter((device) => familyOf(maps.find((other) => other.id === device.config.map)) === familyOf(map));
  const related = readable.filter((device) => rootOf(maps, device.config.map) === rootOf(maps, reader));
  const picked = chosen && readable.filter((device) => chosen.includes(device.config.id));
  // 고른 기기가 멈췄다고 다른 기기를 대신 읽으면 엉뚱한 결과를 믿게 된다
  const targets = picked ?? related;
  const missing = chosen ? chosen.length - targets.length : 0;
  const target = !chosen ? '' : chosen.length === 1 ? chosen[0]! : '*';

  const rev = (id: string) => revisionOf(maps, id);
  const key = mode === 'file' ? `file ${text}` : JSON.stringify([reader, rev(reader), ...targets.map((device) => [device.config, rev(device.config.map)])]);
  const name = (id: string) => snapshot?.devices.find((device) => device.config.id === id)?.config.name ?? id;
  const run = async () => {
    setBusy(true);
    try {
      const report = await (mode === 'map' ? call<Report>('verify', { reader, devices: targets.map((device) => device.config.id) }) : call<Report>('compare_readings', { text }));
      const ways: Record<string, Way> = Object.fromEntries((snapshot?.devices ?? []).map(({ config }) => [config.id, mode === 'file' ? 'file' : (protocolOf(protocols, config)?.verify ?? 'store')]));
      const read = mode === 'map' ? (await call<MapDetails>('get_map', { id: reader })).resolved : null;
      setResult({
        map: read,
        report,
        key,
        ways,
        time: new Date().toLocaleTimeString('en-GB'),
        label: mode === 'file' ? t('수집기가 읽은 값', 'Values from the collector') : t(`읽는 쪽 ${map?.name} · 기기 ${targets.length}대`, `Reading as ${map?.name} · ${targets.length} device(s)`),
      });
      setAll(false);
    } catch (error) {
      fail(error);
    } finally {
      setBusy(false);
    }
  };
  const stale = !!result && result.key !== key;

  return (
    <div className="flex h-full flex-col">
      <div className="flex flex-wrap items-end gap-3 border-b px-3 py-2">
        <Field label={t('방법', 'Method')} className="w-44">
          <Select
            value={mode}
            onChange={setMode}
            options={[
              { value: 'map', label: t('맵으로 읽어 보기', 'Read with a map') },
              { value: 'file', label: t('수집기가 읽은 값 넣기', 'Paste collector readings') },
            ]}
          />
        </Field>
        {mode === 'map' ? (
          <>
            <Field label={t('읽는 쪽 맵 (수집기 설정)', 'Reading map')} className="w-44">
              <Select value={reader} onChange={onReader} options={maps.map((map) => ({ value: map.id, label: map.name }))} />
            </Field>
            <Field label={t('읽을 기기', 'Devices to read')} className="w-52">
              <Select
                value={target}
                onChange={(id) => onTargets(id ? (id === '*' ? chosen : [id]) : null)}
                options={[
                  { value: '', label: t(`이 맵과 변형의 기기 ${related.length}대`, `${related.length} device(s) of this map and its variants`) },
                  ...(target === '*' ? [{ value: '*', label: t(`방금 만든 기기 ${targets.length}대`, `${targets.length} devices just created`) }] : []),
                  ...(chosen?.length === 1 && missing ? [{ value: target, label: t(`${name(target)} (정지됨)`, `${name(target)} (stopped)`) }] : []),
                  ...readable.map(({ config }) => ({ value: config.id, label: config.name })),
                ]}
              />
            </Field>
            <Button disabled={busy || !targets.length || missing > 0 || !reader} onClick={() => void run()}>
              {busy ? t('비교하는 중', 'Comparing') : t('비교 실행', 'Compare')}
            </Button>
          </>
        ) : (
          <label className="flex h-8 items-center gap-2 text-[13px]">
            <Switch
              checked={frozen}
              disabled={!running.length}
              onCheckedChange={(on) =>
                void call(on ? 'freeze_values' : 'unfreeze_values')
                  .then(refresh)
                  .catch(fail)
              }
            />
            {t('모든 기기의 값 멈추기', 'Freeze the values of all devices')}
          </label>
        )}
      </div>

      <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-auto p-3">
        {!running.length ? (
          <Note tone="info">{t('비교하려면 기기를 먼저 실행하세요.', 'Start a device first.')}</Note>
        ) : (
          mode === 'map' && (missing > 0 ? (
            <Note>{t(`고른 기기 중 ${missing}대가 실행 중이 아니거나 이 맵으로 읽을 수 없습니다. 기기를 실행하거나 읽을 기기를 다시 고르세요.`, `${missing} of the chosen devices is not running or cannot be read with this map. Start it or choose again.`)}</Note>
          ) : !targets.length && <Note tone="info">{t('이 맵과 변형 중에 실행 중인 기기가 없습니다. 읽을 기기를 고르거나 기기를 실행하세요.', 'No device of this map or its variants is running. Choose a device or start one.')}</Note>)
        )}
        {mode === 'file' && (
          <div className="flex max-w-3xl flex-col gap-2">
            <p className="text-[13px] text-muted-foreground">
              {t('값을 멈춘 뒤 수집기를 한 번 돌리고, 읽은 값을 붙여넣으세요. device 에는 기기 ID 나 이름을 씁니다.', 'Freeze the values, run your collector once, then paste what it read. Use the device id or name for device.')}
            </p>
            <Textarea className="min-h-28 font-mono text-[13px]" aria-label={t('읽은 값', 'Readings')} placeholder={`device,point,value\n${running[0]?.config.id ?? 'power-meter-1'},voltage,220.1`} value={text} onChange={(event) => setText(event.target.value)} />
            <Button className="self-start" disabled={busy || !text.trim() || !frozen} onClick={() => void run()}>
              {t('비교 실행', 'Compare')}
            </Button>
          </div>
        )}
        {result ? (
          <Results result={result} stale={stale} all={all} onAll={setAll} onDevice={onDevice} />
        ) : (
          mode === 'map' && running.length > 0 && <Empty title={t('이 맵으로 설정된 수집기가 기기를 어떻게 읽는지 봅니다', 'See how a collector set up with this map would read the devices')} />
        )}
      </div>
    </div>
  );
}

function Results({ result, stale, all, onAll, onDevice }: { result: Result; stale: boolean; all: boolean; onAll: (all: boolean) => void; onDevice: (id: string) => void }) {
  const { t } = usePreferences();
  const { devices } = result.report;
  const chance = devices.reduce((sum, device) => sum + device.coincidences, 0);
  const pass = devices.filter((device) => device.passed).length;
  const differs = (row: ReportRow) => row.status !== 'match' || row.causes.length > 0;
  return (
    <section className="flex flex-col gap-3" aria-live="polite">
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1">
        <h2 className="text-sm font-semibold">{t(`기기 ${devices.length}대 중 ${pass}대가 모두 일치합니다`, `${pass} of ${devices.length} devices match completely`)}</h2>
        <span className="text-xs text-muted-foreground">
          {result.label} · {result.time}
        </span>
        <label className="ml-auto flex items-center gap-2 text-[13px]">
          <Switch checked={all} onCheckedChange={onAll} />
          {t('일치한 항목도 보기', 'Show matching points')}
        </label>
      </div>
      {stale && <Note>{t('이전 조건의 결과입니다. 조건이나 맵이 바뀌었으니 다시 비교하세요.', 'This result is from earlier conditions. The conditions or maps have changed, so compare again.')}</Note>}
      {chance > 0 && (
        <Note>
          {t(
            `설정이 다른데 지금 값만 우연히 같은 항목이 ${chance}개 있어 불일치로 봅니다. 값이 0 이면 값 생성을 설정한 뒤 다시 비교하세요.`,
            `${chance} point(s) are set up differently and only happen to have the same value now, so they count as differences. If the values are 0, add generated values and compare again.`,
          )}
        </Note>
      )}
      {devices.map((device) => {
        const way = result.ways[device.device] ?? 'store';
        const rows = all ? device.rows : device.rows.filter(differs);
        const Icon = device.passed ? CheckIcon : XIcon;
        return (
          <details key={device.device} open={devices.length <= 5 || undefined} className={cn('border bg-card', stale && 'opacity-60')}>
            <summary className="flex min-h-9 cursor-pointer flex-wrap items-center gap-x-3 px-3 text-[13px]">
              <span className={cn('inline-flex items-center gap-1 font-medium', device.passed ? 'text-success' : 'text-destructive')}>
                <Icon className="size-3.5" aria-hidden />
                {device.passed ? t('일치', 'Match') : t('불일치', 'Differs')}
              </span>
              <span className="min-w-0 truncate font-medium">{device.name}</span>
              <span className="text-xs text-muted-foreground">
                {{ wire: t('실제로 요청해 읽음', 'Read over the network'), store: t('맵끼리 비교 (통신하지 않음)', 'Maps compared, no communication'), file: t('수집기 값', 'Collector values') }[way]}
              </span>
              <span className="ml-auto font-mono text-xs text-muted-foreground">
                {device.matched - device.coincidences}/{device.total}
              </span>
              <button className="text-xs underline underline-offset-2" onClick={() => onDevice(device.device)}>
                {t('기기 보기', 'Open device')}
              </button>
            </summary>
            {rows.length > 0 && (
              <div className="overflow-x-auto border-t">
                <table className="w-full text-left text-[13px]">
                  <thead className="text-xs text-muted-foreground">
                    <tr>
                      {[t('항목', 'Point'), t('판정', 'Result'), t('원인', 'Cause'), t('기기 값', 'Device value'), way === 'store' ? t('해석한 값', 'Decoded value') : t('읽은 값', 'Read value')].map((label) => (
                        <th key={label} className="h-8 px-3 font-medium whitespace-nowrap">
                          {label}
                        </th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {rows.map((row) => (
                      <tr key={row.point} className="h-[30px] border-t border-border/60">
                        <td className="px-3">{row.point}</td>
                        <td className={cn('px-3 whitespace-nowrap', row.status === 'match' ? (row.causes.length ? 'text-warning' : 'text-success') : 'text-destructive')}>{statusText(row, way, t)}</td>
                        <td className="px-3">{causeText(row, result.map, t)}</td>
                        <td className="px-3 font-mono">{row.expected ?? '—'}</td>
                        <td className="px-3 font-mono">{row.actual ?? '—'}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </details>
        );
      })}
    </section>
  );
}

export const kindName = (kind: string, t: Translate) =>
  ({ area: t('영역', 'area'), address: t('주소', 'address'), type: t('타입', 'type'), order: t('순서', 'order'), scale: t('배율', 'scale'), offset: t('오프셋', 'offset'), byte: t('바이트 위치', 'byte') })[kind] ?? kind;

function statusText(row: ReportRow, way: Way, t: Translate): string {
  if (row.status === 'match' && row.causes.length) return t('우연히 같음', 'Same by chance');
  // 통신하지 않은 비교에서 '오류 응답'이라고 하면 기기가 거절한 것으로 읽힌다
  if (row.status === 'exception' && way === 'store') return t('기기에 없는 주소', 'No such address');
  return { match: t('일치', 'Match'), mismatch: t('값이 다름', 'Wrong value'), exception: t('오류 응답', 'Error reply'), timeout: t('응답 없음', 'No reply'), unpaired: t('짝 없음', 'Unpaired') }[row.status];
}

function causeText(row: ReportRow, map: BaseMap | null, t: Translate): string {
  if (row.detail === 'missingInDevice') return t('기기 맵에 없는 항목', 'Not in the device map');
  if (row.detail === 'missingInReader') return t('읽는 쪽에 없는 항목', 'Not read by the collector');
  const one = (cause: Cause) => {
    const [reader, device] = causeSides(cause, row.causes, map, row.point);
    return t(`${kindName(cause.kind, t)}: 읽는 쪽 ${reader} / 기기 ${device}`, `${cause.kind}: collector ${reader} / device ${device}`);
  };
  const causes = row.causes.map(one).join(' · ');
  if (causes) return row.certain ? causes : t(`추정: ${causes}`, `Likely: ${causes}`);
  return row.status === 'mismatch' ? t('원인을 찾지 못했습니다', 'No cause found') : (row.detail ?? '');
}
