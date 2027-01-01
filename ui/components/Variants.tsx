'use client';

import { useEffect, useMemo, useState } from 'react';
import { DeviceState, Field, Mark, Note, Select } from '@/components/common';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import { Input } from '@/components/ui/input';
import { causeSides } from '@/lib/address';
import { call } from '@/lib/api';
import { canBatch, placeOf, protocolOf, unitOf } from '@/lib/devices';
import { parseNumbers } from '@/lib/edit';
import { explain, issueText } from '@/lib/messages';
import type { Translate } from '@/lib/i18n';
import { usePreferences } from '@/lib/preferences';
import { familyOf, MODBUS, useProtocols } from '@/lib/protocols';
import { AREAS, type Area, type BaseMap, type DataType, type Device, type MapDetails, type Op, ORDERS, type Order, TYPES, type VariantResult } from '@/lib/types';

export function Variants({
  details,
  unsaved,
  devices,
  refresh,
  fail,
  onDevices,
}: {
  details: MapDetails;
  unsaved: boolean;
  devices: Device[];
  refresh: () => Promise<void>;
  fail: (error: unknown) => void;
  onDevices: (id: string) => void;
}) {
  const { t, language } = usePreferences();
  const base = details.resolved;
  const modbus = familyOf(base) === MODBUS;
  const all = useProtocols();
  const protocols = useMemo(() => all.filter((protocol) => protocol.family === familyOf(base) && protocol.ready), [all, base]);
  const memory = modbus || !!protocols[0]?.memory;
  const canShift = modbus || !!protocols[0]?.shift;
  const [chosen, setChosen] = useState<string | null>(null);
  const protocol = protocols.find((protocol) => protocol.id === chosen) ?? protocols[0];
  const [shifts, setShifts] = useState('');
  const [area, setArea] = useState<Area | ''>('');
  const [orders, setOrders] = useState<Order[]>([]);
  const [swap16, setSwap16] = useState(false);
  const [scales, setScales] = useState('');
  const [from, setFrom] = useState<DataType | ''>('');
  const [to, setTo] = useState<DataType>('uint32');
  const [moveFrom, setMoveFrom] = useState<Area | ''>('');
  const [moveTo, setMoveTo] = useState<Area>('input');
  const [removed, setRemoved] = useState<string[]>([]);
  const [wanted, setRun] = useState(true);
  const batch = !!protocol && canBatch(protocol);
  const run = wanted && batch;
  const [typedPort, setPort] = useState<string | null>(null);
  const port = typedPort ?? String(protocol?.defaultPort ?? 5020);
  const portNumber = Number(port);
  const portOk = !run || (Number.isInteger(portNumber) && portNumber > 0 && portNumber < 65536);
  const [preview, setPreview] = useState<{ key: string; variants: VariantResult[] } | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [created, setCreated] = useState<{ variants: VariantResult[] } | null>(null);

  const axes = useMemo(() => {
    const by = parseNumbers(shifts, true);
    const times = parseNumbers(scales, false);
    if (!by || !times || times.includes(0)) return null;
    const out: Op[][] = [
      (canShift ? by : []).filter(Boolean).map((by) => ({ op: 'shift', by, ...(area && { area }) })),
      (memory ? orders : []).map((to) => ({ op: 'order', to })),
      memory && swap16 ? [{ op: 'order', to: 'BA' }] : [],
      times.map((times) => ({ op: 'scale', times })),
      from ? [{ op: 'retype', from, to }] : [],
      moveFrom ? [{ op: 'move', from: moveFrom, to: moveTo }] : [],
      removed.length ? [{ op: 'remove', points: removed }] : [],
    ];
    return out.filter((axis) => axis.length > 0);
  }, [shifts, area, orders, swap16, scales, from, to, moveFrom, moveTo, removed, canShift, memory]);

  const request = useMemo(
    () => axes && axes.length > 0 && portOk && { base: details.map.id, axes, devices: run ? { port: portNumber, protocol: protocol?.id, start: true } : null },
    [axes, details.map.id, run, portNumber, portOk, protocol?.id],
  );
  // 입력이 바뀌면 새 미리보기가 올 때까지 만들지 못하게 한다. 기준 맵이나 기기가 바뀌어도 다시 본다
  const taken = devices.map(({ config }) => `${config.id}:${config.port}:${config.unitId}`).join();
  const key = `${JSON.stringify(request)} ${details.rev} ${taken}`;
  useEffect(() => {
    setProblem(axes ? null : t('숫자를 쉼표로 구분해 넣으세요. 배율에는 0 을 쓸 수 없습니다', 'Separate numbers with commas. A scale of 0 is not possible'));
    if (!request) return setPreview(null);
    let current = true;
    const timer = setTimeout(() => {
      call<{ variants: VariantResult[] }>('create_variants', { ...request, preview: true }).then(
        ({ variants }) => current && setPreview({ key, variants }),
        (error) => {
          if (!current) return;
          setPreview(null);
          setProblem(explain(error, language));
        },
      );
    }, 200);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [axes, request, key, language, t]);

  if (!base)
    return (
      <div className="p-3">
        <Note tone="error">{explain(details.error, language)}</Note>
      </div>
    );

  const create = async () => {
    if (!request) return;
    setBusy(true);
    try {
      const result = await call<{ variants: VariantResult[] }>('create_variants', request);
      await refresh();
      setCreated(result);
      setShifts('');
      setOrders([]);
      setSwap16(false);
      setScales('');
      setFrom('');
      setMoveFrom('');
      setRemoved([]);
    } catch (error) {
      fail(error);
    } finally {
      setBusy(false);
    }
  };

  const any = t('바꾸지 않음', 'No change');
  const areaOptions = AREAS.map((area) => ({ value: area, label: area }));
  const variants = preview?.variants ?? [];
  const broken = variants.filter((variant) => variant.error || variant.issues.length).length;
  // 풀 수 없는 조합은 저장하지 않는다
  const makable = variants.filter((variant) => !variant.error).length;
  const fresh = preview?.key === key;

  return (
    <div className="flex h-full flex-col">
      <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-auto min-[1100px]:grid min-[1100px]:grid-cols-[340px_minmax(0,1fr)] min-[1100px]:overflow-hidden">
        <div className="panel flex shrink-0 flex-col gap-4 px-4 py-4 min-[1100px]:overflow-auto!">
          <div>
            <h2 className="text-[14.5px] font-semibold tracking-[-0.012em]">{t('바꿀 내용', 'What to change')}</h2>
            <p className="mt-1 text-xs leading-[18px] text-muted-foreground">{t('여러 개를 고르면 모든 조합을 만듭니다.', 'Every combination of your choices is created.')}</p>
          </div>
          {canShift && (
            <div className="flex gap-2">
              <Field label={t('주소 밀기', 'Shift addresses')} hint={t('예: 1, -1, 100', 'e.g. 1, -1, 100')} className="flex-1">
                <Input autoFocus className="font-mono" value={shifts} onChange={(event) => setShifts(event.target.value)} />
              </Field>
              {modbus && (
                <Field label={t('밀 영역', 'Area')} className="w-28">
                  <Select value={area} onChange={setArea} options={[{ value: '', label: t('전체', 'All') }, ...areaOptions]} />
                </Field>
              )}
            </div>
          )}
          {memory && (
            <fieldset className="flex flex-col gap-1.5">
              <legend className="mb-1.5 text-xs font-medium text-muted-foreground">{t('32·64비트 순서 (지금 {0})', '32/64-bit order (now {0})', [base.order])}</legend>
              <div className="flex flex-wrap gap-x-4 gap-y-2">
                {ORDERS.map((order) => (
                  <label key={order} className="digits flex items-center gap-1.5 text-[13px]">
                    <Checkbox checked={orders.includes(order)} onCheckedChange={(on) => setOrders(ORDERS.filter((other) => (other === order ? on : orders.includes(other))))} />
                    {order}
                  </label>
                ))}
              </div>
              <label className="mt-1.5 flex items-center gap-1.5 text-[13px]">
                <Checkbox checked={swap16} onCheckedChange={setSwap16} />
                {t('16비트도 바이트를 뒤집기 (BA)', 'Also swap the bytes of 16-bit values (BA)')}
              </label>
            </fieldset>
          )}
          <Field label={t('정수 항목의 배율에 곱하기', 'Multiply the scale of integers')} hint={t('예: 0.1, 10', 'e.g. 0.1, 10')}>
            <Input className="font-mono" value={scales} onChange={(event) => setScales(event.target.value)} />
          </Field>
          <div className="flex gap-2">
            <Field label={t('타입 바꾸기', 'Change type')} className="flex-1">
              <Select value={from} onChange={setFrom} options={[{ value: '', label: any }, ...TYPES.filter((type) => base.points.some((point) => point.type === type)).map((type) => ({ value: type, label: type }))]} />
            </Field>
            {from && (
              <Field label={t('새 타입', 'New type')} className="flex-1">
                <Select value={to} onChange={setTo} options={TYPES} />
              </Field>
            )}
          </div>
          {modbus && (
            <div className="flex gap-2">
              <Field label={t('영역 옮기기', 'Move area')} className="flex-1">
                <Select value={moveFrom} onChange={setMoveFrom} options={[{ value: '', label: any }, ...areaOptions]} />
              </Field>
              {moveFrom && (
                <Field label={t('새 영역', 'New area')} className="flex-1">
                  <Select value={moveTo} onChange={setMoveTo} options={AREAS} />
                </Field>
              )}
            </div>
          )}
          <details className="text-[13px]">
            <summary className="cursor-pointer rounded-sm text-xs font-medium text-muted-foreground outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring">{t('항목 빼기 ({0})', 'Remove points ({0})', [removed.length])}</summary>
            <div className="mt-2 flex flex-wrap gap-x-3 gap-y-1.5">
              {base.points.map((point) => (
                <label key={point.name} className="flex items-center gap-1.5">
                  <Checkbox checked={removed.includes(point.name)} onCheckedChange={(on) => setRemoved(on ? [...removed, point.name] : removed.filter((name) => name !== point.name))} />
                  {point.name}
                </label>
              ))}
            </div>
          </details>
        </div>

        <div className="panel flex flex-1 shrink-0 flex-col gap-3 px-4 py-4 min-[1100px]:overflow-auto!">
          {unsaved && <Note>{t('저장하지 않은 편집은 복제본에 들어가지 않습니다. 먼저 저장하세요.', 'Unsaved edits are not part of the variants. Save first.')}</Note>}
          {problem && <Note tone="error">{problem}</Note>}
          {variants.length > 0 ? (
            <>
              <h2 className="text-[14.5px] font-semibold tracking-[-0.012em]">
                {t('만들 복제본 {0}개', '{0} variant(s) to create', [makable])}
                {broken > 0 && <span className="text-destructive"> · {t('{0}개는 문제가 있어 실행되지 않습니다', '{0} have problems and will not run', [broken])}</span>}
              </h2>
              <Table variants={variants} base={base} />
            </>
          ) : created ? (
            <Created base={base} variants={created.variants} devices={devices} onDevices={onDevices} />
          ) : (
            !problem && (
              <div className="flex flex-1 flex-col items-center justify-center gap-3 py-8 text-center">
                <Mark />
                <p className="max-w-sm text-[13px] leading-[1.55] text-muted-foreground">
                  {t('현장마다 조금씩 다른 맵을 한 번에 만듭니다. 바꿀 내용을 고르면 무엇이 어떻게 달라지는지 여기에 보입니다.', 'Create maps that differ a little from site to site. Choose what to change and see the effect here.')}
                </p>
              </div>
            )
          )}
        </div>
      </div>

      <div className="panel mt-3 flex min-h-14 shrink-0 flex-wrap items-center gap-x-4 gap-y-2 px-4 py-2 text-[13px]">
        <label className="flex items-center gap-2">
          <Checkbox checked={run} disabled={!batch} onCheckedChange={setRun} />
          {t('서버도 만들어 바로 실행', 'Also create devices and start them')}
        </label>
        {run && protocols.length > 1 && (
          <Select className="w-44" aria-label={t('프로토콜', 'Protocol')} value={protocol?.id ?? ''} onChange={setChosen} options={protocols.filter(canBatch).map((protocol) => ({ value: protocol.id, label: protocol.name }))} />
        )}
        {run && (
          <label className="flex items-center gap-2">
            {t('시작 포트', 'First port')}
            <Input className="w-20 digits" value={port} onChange={(event) => setPort(event.target.value)} aria-invalid={!portOk} />
          </label>
        )}
        {!batch && protocol && <span className="text-xs text-muted-foreground">{t('이 프로토콜은 서버마다 접속 설정이 필요해 서버 화면에서 추가해야 합니다', 'This protocol needs settings for each device, so add them in the device view')}</span>}
        <Button className="ms-auto" disabled={busy || !fresh || !makable || unsaved} onClick={() => void create()}>
          {!makable ? t('바꿔서 복제', 'Duplicate with changes') : run ? t('복제본 {0}개 만들고 실행', 'Create and start {0}', [makable]) : t('복제본 {0}개 만들기', 'Create {0}', [makable])}
        </Button>
      </div>
    </div>
  );
}

function Table({ variants, base, devices, onDevice }: { variants: VariantResult[]; base: BaseMap; devices?: Device[]; onDevice?: (id: string) => void }) {
  const { t, language } = usePreferences();
  const protocols = useProtocols();
  return (
    <div className="inset-box overflow-x-auto">
      <table className="w-full text-start text-[13px]">
        <thead className="caption bg-card">
          <tr>
            {[t('복제본', 'Variant'), t('달라지는 예', 'Example of the change'), t('접속점', 'Endpoint'), ...(devices ? [t('상태', 'State')] : [])].map((label) => (
              <th key={label} className="h-9 px-3 text-start font-medium whitespace-nowrap">
                {label}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {variants.map(({ id, label, example, device: config, error, issues }) => {
            const device = devices?.find((device) => device.config.id === config?.id);
            const protocol = config ? protocolOf(protocols, config) : undefined;
            const problem = error ? explain(error, language) : issues[0] ? issueText(issues[0], language) : null;
            return (
              <tr key={id} className="border-t border-border/70 align-top leading-5">
                <td className="px-3 py-1.5 font-medium whitespace-nowrap" title={`maps/${id}.yaml`}>
                  {label}
                </td>
                <td className="px-3 py-1.5">
                  {problem ? (
                    <span className="text-destructive">{problem}</span>
                  ) : (
                    example && (
                      <>
                        {example.point}: {example.causes.map((cause) => `${kindName(cause.kind, t)} ${causeSides(cause, example.causes, base, example.point).join(' → ')}`).join(', ')}
                      </>
                    )
                  )}
                </td>
                <td className="px-3 py-1.5 digits whitespace-nowrap">{config ? [placeOf(protocol, config), unitOf(protocol, config, language)].filter(Boolean).join(' · ') : '—'}</td>
                {devices && (
                  <td className="px-3 py-1.5">
                    {device ? (
                      <>
                        <button className="underline-offset-2 hover:underline" onClick={() => onDevice?.(device.config.id)}>
                          <DeviceState device={device} />
                        </button>
                        {device.note && <span className="block text-xs text-destructive">{explain(device.note, language)}</span>}
                      </>
                    ) : (
                      <span className="text-xs text-muted-foreground">{error ? t('만들지 않음', 'Not created') : t('맵만 만듦', 'Map only')}</span>
                    )}
                  </td>
                )}
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

/** 만든 자리에 결과를 남겨, 실행하지 못한 기기와 다음에 할 일을 바로 볼 수 있게 한다. */
function Created({ base, variants, devices, onDevices }: { base: BaseMap; variants: VariantResult[]; devices: Device[]; onDevices: (id: string) => void }) {
  const { t } = usePreferences();
  const first = variants.find((variant) => variant.device)?.device?.id;
  const made = variants.filter((variant) => !variant.error).length;
  const running = devices.filter((device) => device.running && variants.some((variant) => variant.device?.id === device.config.id)).map((device) => device.config.id);
  return (
    <>
      <h2 className="text-[14.5px] font-semibold tracking-[-0.012em]">{t('복제본 {0}개를 만들었습니다. 실행 중인 서버 {1}대', 'Created {0} variant(s), {1} device(s) running', [made, running.length])}</h2>
      <Table variants={variants} base={base} devices={devices} onDevice={onDevices} />
      {first && (
        <Button variant="outline" className="self-start" onClick={() => onDevices(first)}>
          {t('서버 보기', 'Open devices')}
        </Button>
      )}
    </>
  );
}

const kindName = (kind: string, t: Translate) =>
  ({ area: t('영역', 'area'), address: t('주소', 'address'), type: t('타입', 'type'), order: t('순서', 'order'), scale: t('배율', 'scale'), offset: t('오프셋', 'offset'), byte: t('바이트 위치', 'byte') })[kind] ?? kind;
