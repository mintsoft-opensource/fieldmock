'use client';

import { cn } from 'cn';
import { LockIcon, PlusIcon, XIcon } from 'lucide-react';
import { useEffect, useState } from 'react';
import { CommitInput, Field, Select } from '@/components/common';
import { Button } from '@/components/ui/button';
import { formatAddress, parseAddress } from '@/lib/address';
import { call } from '@/lib/api';
import { fixedValue, isBitArea, isMultiWord, isNumeric, uniqueName } from '@/lib/edit';
import type { Translate } from '@/lib/i18n';
import { usePreferences } from '@/lib/preferences';
import { AREAS, type BaseMap, type BitField, type Device, ORDERS, ORDERS16, type Order, type Point, type PointView, type Source, SOURCES, type SourceKind, TYPES } from '@/lib/types';

export function areaName(area: Point['area'], t: Translate): string {
  return { holding: 'Holding', input: 'Input', coil: t('코일', 'Coil'), discrete: t('접점 입력', 'Discrete') }[area];
}

const sourceName = (kind: SourceKind, t: Translate) =>
  ({
    fixed: t('고정값', 'Fixed'),
    sine: t('사인', 'Sine'),
    saw: t('톱니', 'Sawtooth'),
    square: t('구형', 'Square'),
    random: t('임의값', 'Random'),
    walk: t('조금씩 변화', 'Random walk'),
    counter: t('증가', 'Counter'),
  })[kind];

export function sourceText(source: Source | undefined, t: Translate): string {
  if (!source) return '';
  return source.kind === 'fixed' ? `= ${source.value}` : `${sourceName(source.kind, t)} ${source.min}~${source.max}`;
}

function newSource(kind: SourceKind, old: Source | undefined, point: Point): Source {
  if (kind === 'fixed') return { kind, value: point.type === 'bool' ? true : point.type === 'string' ? '' : (old?.min ?? 0) };
  const range = { kind, min: old?.min ?? 0, max: old?.max ?? (point.type === 'bool' ? 1 : 100) };
  if (kind === 'random') return range;
  return kind === 'walk' || kind === 'counter' ? { ...range, step: old?.step ?? 1 } : { ...range, periodSec: old?.periodSec ?? 60 };
}

/** 항목 하나의 모든 설정. 고치면 바로 맵에 반영된다 */
export function Inspector({
  point,
  map,
  problem,
  editable,
  memory,
  view,
  device,
  onChange,
  onReject,
  fail,
}: {
  point: Point;
  map: Pick<BaseMap, 'notation' | 'order' | 'order16'>;
  problem: boolean;
  editable: boolean;
  /** 바이트 위치가 뜻을 가지는 주소 체계인지 */
  memory: boolean;
  view: PointView | undefined;
  device: Device | undefined;
  onChange: (fields: Partial<Point>) => void;
  /** 이유를 알리고 false 를 돌려주어 입력이 칸에 남게 한다 */
  onReject: (reason: string) => false;
  fail: (error: unknown) => void;
}) {
  const { t } = usePreferences();
  const { source } = point;
  // Modbus 가 아닌 항목에는 영역이 없다
  const area = point.at === undefined ? point.area : null;
  const wide = isMultiWord(point.type);
  const ordered = memory && !['bool', 'int8', 'uint8'].includes(point.type);
  const kinds = point.type === 'string' ? (['fixed'] as const) : SOURCES;
  const number = (label: string, value: number | undefined, commit: (value: number) => void, fix?: string) => (
    <Field label={label} fix={fix}>
      <CommitInput
        className="boxed digits"
        disabled={!editable}
        value={String(value ?? 0)}
        onCommit={(text) => {
          if (text.trim() && Number.isFinite(Number(text))) commit(Number(text));
        }}
      />
    </Field>
  );
  const setSource = (fields: Partial<Source>) => source && onChange({ source: { ...source, ...fields } });

  return (
    <section className="flex flex-col gap-4" aria-label={point.name}>
      {view && device && <LiveValue key={`${device.config.id}:${point.name}`} device={device.config.id} view={view} unit={point.unit} large fail={fail} />}
      <div className="grid grid-cols-2 gap-x-2.5 gap-y-3">
        <Field fix="name" label={t('이름', 'Name')} className="col-span-2">
          <CommitInput data-field="name" className="boxed" disabled={!editable} value={point.name} onCommit={(name) => onChange({ name: name.trim() })} />
        </Field>
        <Field fix="address" label={t('주소', 'Address')} className={cn(!area && 'col-span-2')}>
          <CommitInput
            className="boxed digits"
            aria-invalid={problem}
            disabled={!editable}
            value={area ? formatAddress(area, point.address, map.notation) : (point.at ?? '')}
            onCommit={(text) => {
              if (!area) return onChange({ at: text.trim() });
              const parsed = parseAddress(text, map.notation);
              if (!parsed) return onReject(`cannot read address "${text}"`);
              onChange(parsed);
            }}
          />
        </Field>
        {area && (
          <Field fix="area" label={t('영역', 'Area')}>
            <Select disabled={!editable} value={area} options={AREAS.map((area) => ({ value: area, label: areaName(area, t) }))} onChange={(area) => onChange({ area })} />
          </Field>
        )}
        <Field fix="type" label={t('타입', 'Type')}>
          <Select disabled={!editable || isBitArea(point)} value={point.type} options={TYPES} onChange={(type) => onChange({ type })} />
        </Field>
        {ordered && (
          <Field fix="order" label={t('순서', 'Order')}>
            <Select disabled={!editable} value={point.order ?? ''} options={[{ value: '' as const, label: `(${wide ? map.order : (map.order16 ?? 'AB')})` }, ...(wide ? ORDERS : ORDERS16).map((order: Order) => ({ value: order, label: order }))]} onChange={(order) => onChange({ order: order || undefined })} />
          </Field>
        )}
        {isNumeric(point.type) && (
          <Field fix="scale" label={t('배율', 'Scale')}>
            <CommitInput
              className="boxed digits"
              disabled={!editable}
              value={String(point.scale ?? 1)}
              onCommit={(text) => {
                const scale = Number(text);
                if (!text.trim() || !Number.isFinite(scale) || scale === 0) return onReject(`cannot read scale "${text}"`);
                onChange({ scale });
              }}
            />
          </Field>
        )}
        {isNumeric(point.type) && number(t('오프셋', 'Offset'), point.offset, (offset) => onChange({ offset }))}
        <Field label={t('단위', 'Unit')}>
          <CommitInput className="boxed" disabled={!editable} value={point.unit ?? ''} onCommit={(unit) => onChange({ unit: unit.trim() })} />
        </Field>
        {!isBitArea(point) || area === 'coil' ? (
          <Field label={t('클라이언트 쓰기', 'Client writes')}>
            <Select
              disabled={!editable || area === 'input'}
              value={area === 'input' ? 'r' : (point.access ?? 'rw')}
              options={[
                { value: 'rw', label: t('허용', 'Allowed') },
                { value: 'r', label: t('거부', 'Refused') },
              ]}
              onChange={(access) => onChange({ access })}
            />
          </Field>
        ) : null}
        {point.type === 'string' && number(t('바이트 길이', 'Bytes'), point.length, (length) => Number.isInteger(length) && length > 0 && length <= 250 && onChange({ length }), 'length')}
        {memory && (point.type === 'int8' || point.type === 'uint8') && (
          <Field label={t('바이트 위치', 'Byte')}>
            <Select
              disabled={!editable}
              value={point.byte ?? 'low'}
              options={[
                { value: 'high', label: t('상위', 'High') },
                { value: 'low', label: t('하위', 'Low') },
              ]}
              onChange={(byte) => onChange({ byte })}
            />
          </Field>
        )}
        <Field label={t('설명', 'Description')} className="col-span-2">
          <CommitInput className="boxed" disabled={!editable} value={point.description ?? ''} onCommit={(description) => onChange({ description })} />
        </Field>
        <Field fix="source" label={t('값 생성', 'Generated value')} className="col-span-2">
          <Select
            disabled={!editable}
            value={source?.kind ?? ('none' as SourceKind | 'none')}
            options={[{ value: 'none', label: t('없음 (0)', 'None (0)') }, ...kinds.map((kind) => ({ value: kind, label: sourceName(kind, t) }))]}
            onChange={(kind) => onChange({ source: kind === 'none' ? undefined : newSource(kind, source, point) })}
          />
        </Field>
        {source?.kind === 'fixed' && (
          <Field fix="value" label={t('값', 'Value')} className="col-span-2">
            {point.type === 'bool' ? (
              <Select disabled={!editable} value={[true, 1, '1', 'true'].includes(source.value ?? false) ? 'true' : 'false'} options={['true', 'false']} onChange={(value) => setSource({ value: value === 'true' })} />
            ) : (
              <CommitInput className="boxed digits" disabled={!editable} value={String(source.value ?? '')} onCommit={(text) => setSource({ value: fixedValue(point.type, text) })} />
            )}
          </Field>
        )}
        {source && source.kind !== 'fixed' && (
          <>
            {number(t('최소', 'Min'), source.min, (min) => setSource({ min }), 'value')}
            {number(t('최대', 'Max'), source.max, (max) => setSource({ max }))}
            {source.periodSec !== undefined && number(t('주기(초)', 'Period (s)'), source.periodSec, (periodSec) => setSource({ periodSec }))}
            {source.step !== undefined && number(t('변화량', 'Step'), source.step, (step) => setSource({ step }))}
          </>
        )}
      </div>
      {point.type === 'uint16' && <Bits bits={point.bits ?? []} view={view} editable={editable} onChange={(bits) => onChange({ bits: bits.length ? bits : undefined })} />}
    </section>
  );
}

export function LiveValue({ device, view, unit, large, fail }: { device: string; view: PointView; unit?: string; /** 값을 표시창으로 크게 보인다 */ large?: boolean; fail: (error: unknown) => void }) {
  const { t } = usePreferences();
  const [text, setText] = useState('');
  const raw = view.raw.map((word) => word.toString(16).toUpperCase().padStart(4, '0')).join(' ');
  const hold = () =>
    call('write_point', { device, point: view.name, value: text }).then(
      () => setText(''),
      (error) => fail(error),
    );
  return (
    <form
      className="flex flex-wrap items-center gap-2 text-[13px]"
      onSubmit={(event) => {
        event.preventDefault();
        if (text.trim()) void hold();
      }}
    >
      {large ? (
        <div className="inset-box w-full px-4 pt-3.5 pb-3">
          <p className="flex items-center justify-between gap-2 text-xs leading-4 font-medium text-muted-foreground">
            <span className="flex min-w-0 items-center gap-2">
              <span className="led size-1.5 shrink-0 rounded-full" aria-hidden />
              <span className="truncate">{t('현재값', 'Live')}</span>
            </span>
            {view.held && (
              <span className="flex shrink-0 items-center gap-1 font-medium text-warning">
                <LockIcon className="size-3" aria-hidden />
                {t('고정', 'Held')}
              </span>
            )}
          </p>
          <p className="mt-2.5 flex flex-wrap items-baseline gap-x-2 select-text">
            <span className={cn('digits min-w-0 leading-none font-semibold tracking-[-0.04em] break-all', view.text.length > 12 ? 'text-lg' : view.text.length > 8 ? 'text-[26px]' : 'text-[40px]')}>{view.text}</span>
            {unit && <span className="text-sm text-muted-foreground">{unit}</span>}
          </p>
          <Trend view={view} />
          <p className="font-mono text-[11px] leading-4 break-all text-muted-foreground select-text">{raw}</p>
        </div>
      ) : (
        <span className="font-mono text-xs text-muted-foreground select-text">{raw}</span>
      )}
      <input className={cn('cell boxed h-8 digits placeholder:font-sans placeholder:tracking-normal', large ? 'w-0 flex-1' : 'w-36')} aria-label={t('고정할 값', 'Value to hold')} placeholder={t('고정할 값', 'Value to hold')} value={text} onChange={(event) => setText(event.target.value)} onKeyDown={(event) => event.code === 'KeyZ' && event.stopPropagation()} />
      <Button type="submit" size="sm" variant="outline" disabled={!text.trim()}>
        {t('고정', 'Hold')}
      </Button>
      {view.held && (
        <Button type="button" size="sm" variant="ghost" onClick={() => void call('release_point', { device, point: view.name }).catch(fail)}>
          {t('자동으로 되돌리기', 'Back to generated')}
        </Button>
      )}
    </form>
  );
}

const KEPT = 90;

/** 이 화면을 연 뒤로 읽은 값의 추이 */
function Trend({ view }: { view: PointView }) {
  const [values, setValues] = useState<number[]>([]);
  useEffect(() => {
    const value = view.text === 'true' ? 1 : view.text === 'false' ? 0 : Number(view.text);
    if (view.text.trim() && Number.isFinite(value)) setValues((values) => [...values, value].slice(-KEPT));
  }, [view]);
  const low = Math.min(...values);
  const span = Math.max(...values) - low;
  const line = values.map((value, index) => `${(((KEPT - values.length + index) / (KEPT - 1)) * 100).toFixed(2)},${(span ? 30 - ((value - low) / span) * 28 : 16).toFixed(2)}`);
  return (
    <svg className="mt-3 mb-2 h-11 w-full border-b border-foreground/10" viewBox="0 0 100 32" preserveAspectRatio="none" aria-hidden>
      <line x1="0" x2="100" y1="16" y2="16" className="stroke-foreground/12" strokeDasharray="1 3" vectorEffect="non-scaling-stroke" />
      {values.length > 1 && <polygon points={`${line[0]!.split(',')[0]},32 ${line.join(' ')} 100,32`} className="fill-primary/12" />}
      {values.length > 1 && <polyline points={line.join(' ')} fill="none" className="stroke-primary" strokeWidth="1.5" strokeLinejoin="round" strokeLinecap="round" vectorEffect="non-scaling-stroke" />}
    </svg>
  );
}

function Bits({ bits, view, editable, onChange }: { bits: BitField[]; view: PointView | undefined; editable: boolean; onChange: (bits: BitField[]) => void }) {
  const { t } = usePreferences();
  const set = (index: number, fields: Partial<BitField>) => onChange(bits.map((bit, at) => (at === index ? { ...bit, ...fields } : bit)));
  const small = (text: string, min: number, max: number) => (/^\d+$/.test(text) && Number(text) >= min && Number(text) <= max ? Number(text) : null);
  const labels = (bit: BitField) =>
    Object.entries(bit.labels ?? {})
      .map(([value, label]) => `${value}=${label}`)
      .join(', ');
  const parse = (text: string) => Object.fromEntries(text.split(',').map((part) => part.split('=').map((side) => side.trim())).filter(([value, label]) => /^\d+$/.test(value ?? '') && label));
  return (
    <div data-fix="bits" className="flex flex-col gap-1">
      {bits.map((bit, index) => (
        <div key={index} className="flex flex-wrap items-center gap-1.5 border-t pt-2 text-[13px]">
          <CommitInput aria-label={t('비트 이름', 'Bit name')} className="w-36 boxed" disabled={!editable} value={bit.name} onCommit={(name) => set(index, { name: name.trim() })} />
          <span className="text-xs text-muted-foreground">{t('비트', 'bit')}</span>
          <CommitInput aria-label={t('시작 비트', 'First bit')} className="w-10 boxed digits" disabled={!editable} value={String(bit.bit)} onCommit={(text) => { const value = small(text, 0, 15); if (value !== null) set(index, { bit: value }); }} />
          <span className="text-xs text-muted-foreground">{t('개수', 'width')}</span>
          <CommitInput aria-label={t('비트 개수', 'Width')} className="w-10 boxed digits" disabled={!editable} value={String(bit.width ?? 1)} onCommit={(text) => { const value = small(text, 1, 16); if (value !== null) set(index, { width: value }); }} />
          <CommitInput aria-label={t('값 이름', 'Value names')} className="min-w-40 flex-1 boxed" placeholder={t('값 이름: 0=정지, 1=자동', 'Value names: 0=off, 1=auto')} disabled={!editable} value={labels(bit)} onCommit={(text) => set(index, { labels: parse(text) })} />
          <span className="w-24 truncate font-mono text-xs">{view?.bits?.[index] && `${view.bits[index].value} ${view.bits[index].label ?? ''}`}</span>
          {editable && (
            <Button variant="ghost" size="icon-xs" aria-label={t('비트 삭제', 'Remove bit')} onClick={() => onChange(bits.toSpliced(index, 1))}>
              <XIcon />
            </Button>
          )}
        </div>
      ))}
      {editable && (
        <Button
          size="xs"
          variant="ghost"
          className="-ms-2 self-start"
          onClick={() => {
            const free = bits.reduce((next, bit) => Math.max(next, bit.bit + (bit.width ?? 1)), 0);
            onChange([...bits, { name: uniqueName(bits as unknown as Point[], 'bit'), bit: Math.min(free, 15) }]);
          }}
        >
          <PlusIcon />
          {t('비트 나누기', 'Split into bits')}
        </Button>
      )}
    </div>
  );
}

