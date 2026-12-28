'use client';

import { useEffect, useMemo, useState } from 'react';
import { Field, Note, Select } from '@/components/common';
import { Button } from '@/components/ui/button';
import { Checkbox } from '@/components/ui/checkbox';
import { Input } from '@/components/ui/input';
import { call } from '@/lib/api';
import { parseNumbers } from '@/lib/edit';
import { explain, issueText } from '@/lib/messages';
import { usePreferences } from '@/lib/preferences';
import { familyOf, MODBUS, useProtocols } from '@/lib/protocols';
import { AREAS, type Area, type DataType, type Device, type MapDetails, type Op, ORDERS, type Order, TYPES, type VariantResult } from '@/lib/types';

export function Variants({
  details,
  unsaved,
  devices,
  onCreated,
  fail,
}: {
  details: MapDetails;
  unsaved: boolean;
  devices: Device[];
  onCreated: (withDevices: boolean) => void;
  fail: (error: unknown) => void;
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
  const [shifts, setShifts] = useState('1');
  const [area, setArea] = useState<Area | ''>('');
  const [orders, setOrders] = useState<Order[]>(base?.order === 'CDAB' ? ['ABCD'] : ['CDAB']);
  const [swap16, setSwap16] = useState(false);
  const [scales, setScales] = useState('');
  const [from, setFrom] = useState<DataType | ''>('');
  const [to, setTo] = useState<DataType>('uint32');
  const [moveFrom, setMoveFrom] = useState<Area | ''>('');
  const [moveTo, setMoveTo] = useState<Area>('input');
  const [removed, setRemoved] = useState<string[]>([]);
  const [wanted, setRun] = useState(true);
  const run = wanted && !!protocol;
  const [typedPort, setPort] = useState<string | null>(null);
  const port = typedPort ?? String(protocol?.defaultPort ?? 5020);
  const [preview, setPreview] = useState<VariantResult[] | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const axes = useMemo(() => {
    const by = parseNumbers(shifts, true);
    const times = parseNumbers(scales, false);
    if (!by || !times || times.includes(0)) return null;
    const out: Op[][] = [
      (canShift ? by : []).map((by) => ({ op: 'shift', by, ...(area && { area }) })),
      (memory ? orders : []).map((to) => ({ op: 'order', to })),
      memory && swap16 ? [{ op: 'order', to: 'BA' }] : [],
      times.map((times) => ({ op: 'scale', times })),
      from ? [{ op: 'retype', from, to }] : [],
      moveFrom ? [{ op: 'move', from: moveFrom, to: moveTo }] : [],
      removed.length ? [{ op: 'remove', points: removed }] : [],
    ];
    return out.filter((axis) => axis.length > 0);
  }, [shifts, area, orders, swap16, scales, from, to, moveFrom, moveTo, removed, canShift, memory]);

  const rev = details.rev;
  useEffect(() => {
    if (!axes) {
      setPreview(null);
      setProblem(t('숫자를 쉼표로 구분해 넣으세요. 배율에는 0 을 쓸 수 없습니다', 'Separate numbers with commas. A scale of 0 is not possible'));
      return;
    }
    let current = true;
    const timer = setTimeout(() => {
      call<{ variants: VariantResult[] }>('create_variants', { base: details.map.id, axes, preview: true }).then(
        ({ variants }) => {
          if (!current) return;
          setPreview(variants);
          setProblem(null);
        },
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
  }, [axes, details.map.id, rev, language, t]);

  if (!base) return <div className="p-3"><Note tone="error">{explain(details.error, language)}</Note></div>;

  const portNumber = Number(port);
  const portOk = !run || (Number.isInteger(portNumber) && portNumber > 0 && portNumber < 65536);
  const create = async () => {
    setBusy(true);
    try {
      const result = await call<{ startErrors: { id: string; error: string }[] }>('create_variants', {
        base: details.map.id,
        axes,
        devices: run ? { port: portNumber, protocol: protocol?.id, start: true } : null,
      });
      if (result.startErrors[0]) fail(result.startErrors[0].error);
      onCreated(run);
    } catch (error) {
      fail(error);
    } finally {
      setBusy(false);
    }
  };

  const any = t('바꾸지 않음', 'No change');
  const areaOptions = AREAS.map((area) => ({ value: area, label: area }));
  const broken = preview?.filter((variant) => variant.error || variant.issues.length).length ?? 0;
  const hasBase = devices.some((device) => device.config.map === details.map.id);
  return (
    <div className="flex max-w-4xl flex-col gap-4 p-4">
      <div>
        <h2 className="font-medium">{t(`${base.name} 의 변형 만들기`, `Create variants of ${base.name}`)}</h2>
        <p className="mt-1 text-sm text-muted-foreground">
          {t('바꿀 항목마다 값을 고르면 모든 조합을 만듭니다. 각 항목을 바꾸지 않은 경우도 조합에 들어갑니다.', 'Choose values for each change and every combination is created, including leaving a change out.')}
        </p>
      </div>
      {unsaved && <Note>{t('저장하지 않은 편집은 변형에 들어가지 않습니다. 먼저 저장하세요.', 'Unsaved edits are not part of the variants. Save first.')}</Note>}

      <div className="grid grid-cols-[repeat(auto-fit,minmax(260px,1fr))] gap-x-6 gap-y-4">
        {canShift && (
          <div className="flex gap-2">
            <Field label={t('주소 밀기', 'Shift addresses')} hint={t('예: 1, -1, 100', 'e.g. 1, -1, 100')} className="flex-1">
              <Input value={shifts} onChange={(event) => setShifts(event.target.value)} />
            </Field>
            {modbus && (
              <Field label={t('밀 영역', 'Area')} className="w-28">
                <Select value={area} onChange={setArea} options={[{ value: '', label: t('전체', 'All') }, ...areaOptions]} />
              </Field>
            )}
          </div>
        )}
        {memory && (
        <fieldset className="flex flex-col gap-1.5 text-xs text-muted-foreground">
          <legend className="mb-1">{t('32·64비트 순서', '32/64-bit order')}</legend>
          <div className="flex flex-wrap gap-3">
            {ORDERS.map((order) => (
              <label key={order} className="flex items-center gap-1.5 font-mono text-[13px] text-foreground">
                <Checkbox checked={orders.includes(order)} onCheckedChange={(on) => setOrders(ORDERS.filter((other) => (other === order ? on : orders.includes(other))))} />
                {order}
              </label>
            ))}
          </div>
          <label className="mt-1 flex items-center gap-1.5 text-[13px] text-foreground">
            <Checkbox checked={swap16} onCheckedChange={setSwap16} />
            {t('16비트도 바이트를 뒤집기 (BA)', 'Also swap the bytes of 16-bit values (BA)')}
          </label>
        </fieldset>
        )}
        <Field label={t('정수 항목의 배율에 곱하기', 'Multiply the scale of integers')} hint={t('예: 0.1, 10', 'e.g. 0.1, 10')}>
          <Input value={scales} onChange={(event) => setScales(event.target.value)} />
        </Field>
        <div className="flex gap-2">
          <Field label={t('타입 바꾸기', 'Change type')} className="flex-1">
            <Select value={from} onChange={setFrom} options={[{ value: '', label: any }, ...TYPES.filter((type) => base.points.some((point) => point.type === type)).map((type) => ({ value: type, label: type }))]} />
          </Field>
          <Field label={t('새 타입', 'New type')} className="flex-1">
            <Select disabled={!from} value={to} onChange={setTo} options={TYPES} />
          </Field>
        </div>
        {modbus && (
        <div className="flex gap-2">
          <Field label={t('영역 옮기기', 'Move area')} className="flex-1">
            <Select value={moveFrom} onChange={setMoveFrom} options={[{ value: '', label: any }, ...areaOptions]} />
          </Field>
          <Field label={t('새 영역', 'New area')} className="flex-1">
            <Select disabled={!moveFrom} value={moveTo} onChange={setMoveTo} options={AREAS} />
          </Field>
        </div>
        )}
        <fieldset className="flex min-w-0 flex-col text-xs text-muted-foreground">
          <legend className="mb-1">{t('항목 빼기', 'Remove points')}</legend>
          <div className="flex max-h-24 flex-wrap gap-x-3 gap-y-1.5 overflow-auto">
            {base.points.map((point) => (
              <label key={point.name} className="flex items-center gap-1.5 text-[13px] text-foreground">
                <Checkbox checked={removed.includes(point.name)} onCheckedChange={(on) => setRemoved(on ? [...removed, point.name] : removed.filter((name) => name !== point.name))} />
                {point.name}
              </label>
            ))}
          </div>
        </fieldset>
      </div>

      {problem && <Note tone="error">{problem}</Note>}
      {preview && (
        <div>
          <h3 className="text-sm font-medium">
            {t(`변형 ${preview.length}개`, `${preview.length} variants`)}
            {broken > 0 && <span className="text-destructive"> · {t(`${broken}개는 문제가 있어 실행되지 않습니다`, `${broken} have problems and will not run`)}</span>}
          </h3>
          <ul className="mt-2 grid max-h-64 grid-cols-[repeat(auto-fill,minmax(220px,1fr))] gap-x-6 overflow-auto text-[13px]">
            {preview.map((variant) => (
              <li key={variant.id} className="border-b py-1">
                <span className="font-mono">{variant.label}</span>
                <span className="block truncate text-xs text-muted-foreground">{variant.id}</span>
                {(variant.error || variant.issues[0]) && <span className="block text-xs text-destructive">{variant.error ? explain(variant.error, language) : issueText(variant.issues[0]!, language)}</span>}
              </li>
            ))}
          </ul>
        </div>
      )}

      <div className="flex flex-wrap items-center gap-4 border-t pt-4">
        <label className="flex items-center gap-2 text-sm">
          <Checkbox checked={run && !!protocol} disabled={!protocol} onCheckedChange={setRun} />
          {t('기기도 만들어 바로 실행', 'Also create devices and start them')}
        </label>
        {run && protocols.length > 1 && (
          <Select className="w-44" aria-label={t('프로토콜', 'Protocol')} value={protocol?.id ?? ''} onChange={setChosen} options={protocols.map((protocol) => ({ value: protocol.id, label: protocol.name }))} />
        )}
        {run && (
          <label className="flex items-center gap-2 text-sm text-muted-foreground">
            {t('포트', 'Port')}
            <Input className="w-20 font-mono" value={port} onChange={(event) => setPort(event.target.value)} aria-invalid={!portOk} />
          </label>
        )}
        <Button disabled={busy || !preview?.length || !portOk || unsaved} onClick={() => void create()}>
          {t(`${preview?.length ?? 0}개 만들기`, `Create ${preview?.length ?? 0}`)}
        </Button>
        {run && !hasBase && <span className="text-xs text-muted-foreground">{t('기준 맵의 기기는 따로 추가해야 합니다', 'A device for the base map has to be added separately')}</span>}
      </div>
    </div>
  );
}
