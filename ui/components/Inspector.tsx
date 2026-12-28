'use client';

import { PlusIcon, XIcon } from 'lucide-react';
import { useState } from 'react';
import { CommitInput, Field, Select } from '@/components/common';
import { Button } from '@/components/ui/button';
import { call } from '@/lib/api';
import { isBitArea, isNumeric, uniqueName } from '@/lib/edit';
import { usePreferences } from '@/lib/preferences';
import { type BitField, type Device, type Point, type PointView, type Source, SOURCES, type SourceKind } from '@/lib/types';

type Translate = (ko: string, en: string) => string;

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

export function Inspector({
  point,
  editable,
  memory,
  view,
  device,
  onChange,
  fail,
}: {
  point: Point;
  editable: boolean;
  /** 바이트 위치가 뜻을 가지는 주소 체계인지 */
  memory: boolean;
  view: PointView | undefined;
  device: Device | undefined;
  onChange: (fields: Partial<Point>) => void;
  fail: (error: unknown) => void;
}) {
  const { t } = usePreferences();
  const { source } = point;
  // Modbus 가 아닌 항목에는 영역이 없다
  const area = point.at === undefined ? point.area : null;
  const kinds = point.type === 'string' ? (['fixed'] as const) : SOURCES;
  const number = (label: string, value: number | undefined, commit: (value: number) => void) => (
    <Field label={label} className="w-24">
      <CommitInput
        className="border-input font-mono"
        disabled={!editable}
        value={String(value ?? 0)}
        onCommit={(text) => {
          if (text.trim() && Number.isFinite(Number(text))) commit(Number(text));
        }}
      />
    </Field>
  );
  const setSource = (fields: Partial<Source>) => source && onChange({ source: { ...source, ...fields } });
  const fixedValue = (text: string) => (point.type === 'bool' ? text === 'true' : point.type === 'string' || !text.trim() || Number.isNaN(Number(text)) ? text : Number.isSafeInteger(Number(text)) || /[.e]/i.test(text) ? Number(text) : text);

  return (
    <section className="flex max-h-[45%] shrink-0 flex-col gap-2 overflow-auto border-t bg-muted/30 px-3 py-2" aria-label={point.name}>
      <div className="flex flex-wrap items-end gap-3">
        <span className="max-w-48 truncate pb-1.5 text-sm font-medium">{point.name}</span>
        <Field label={t('설명', 'Description')} className="min-w-40 flex-1">
          <CommitInput className="border-input" disabled={!editable} value={point.description ?? ''} onCommit={(description) => onChange({ description })} />
        </Field>
        {!isBitArea(point) || area === 'coil' ? (
          <Field label={t('클라이언트 쓰기', 'Client writes')} className="w-28">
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
        {isNumeric(point.type) && number(t('오프셋', 'Offset'), point.offset, (offset) => onChange({ offset }))}
        {point.type === 'string' && number(t('바이트 길이', 'Bytes'), point.length, (length) => Number.isInteger(length) && length > 0 && length <= 250 && onChange({ length }))}
        {memory && (point.type === 'int8' || point.type === 'uint8') && (
          <Field label={t('바이트 위치', 'Byte')} className="w-24">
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
        <Field label={t('값 생성', 'Generated value')} className="w-32">
          <Select
            disabled={!editable}
            value={source?.kind ?? ('none' as SourceKind | 'none')}
            options={[{ value: 'none', label: t('없음 (0)', 'None (0)') }, ...kinds.map((kind) => ({ value: kind, label: sourceName(kind, t) }))]}
            onChange={(kind) => onChange({ source: kind === 'none' ? undefined : newSource(kind, source, point) })}
          />
        </Field>
        {source?.kind === 'fixed' && (
          <Field label={t('값', 'Value')} className="w-28">
            {point.type === 'bool' ? (
              <Select disabled={!editable} value={[true, 1, '1', 'true'].includes(source.value ?? false) ? 'true' : 'false'} options={['true', 'false']} onChange={(value) => setSource({ value: value === 'true' })} />
            ) : (
              <CommitInput className="border-input font-mono" disabled={!editable} value={String(source.value ?? '')} onCommit={(text) => setSource({ value: fixedValue(text) })} />
            )}
          </Field>
        )}
        {source && source.kind !== 'fixed' && (
          <>
            {number(t('최소', 'Min'), source.min, (min) => setSource({ min }))}
            {number(t('최대', 'Max'), source.max, (max) => setSource({ max }))}
            {source.periodSec !== undefined && number(t('주기(초)', 'Period (s)'), source.periodSec, (periodSec) => setSource({ periodSec }))}
            {source.step !== undefined && number(t('변화량', 'Step'), source.step, (step) => setSource({ step }))}
          </>
        )}
      </div>
      {point.type === 'uint16' && <Bits bits={point.bits ?? []} view={view} editable={editable} onChange={(bits) => onChange({ bits: bits.length ? bits : undefined })} />}
      {view && device && <LiveValue key={device.config.id} device={device.config.id} view={view} fail={fail} />}
    </section>
  );
}

export function LiveValue({ device, view, fail }: { device: string; view: PointView; fail: (error: unknown) => void }) {
  const { t } = usePreferences();
  const [text, setText] = useState('');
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
      <span className="text-muted-foreground">{t('현재값', 'Live')}</span>
      <span className="min-w-16 font-mono tabular-nums">{view.text}</span>
      <span className="font-mono text-xs text-muted-foreground">{view.raw.map((word) => word.toString(16).toUpperCase().padStart(4, '0')).join(' ')}</span>
      <input className="cell w-28 border-input font-mono" aria-label={t('고정할 값', 'Value to hold')} placeholder={t('고정할 값', 'Value to hold')} value={text} onChange={(event) => setText(event.target.value)} onKeyDown={(event) => event.code === 'KeyZ' && event.stopPropagation()} />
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
    <div className="flex flex-col gap-1">
      {bits.map((bit, index) => (
        <div key={index} className="flex items-center gap-2 text-[13px]">
          <CommitInput aria-label={t('비트 이름', 'Bit name')} className="w-36 border-input" disabled={!editable} value={bit.name} onCommit={(name) => set(index, { name: name.trim() })} />
          <span className="text-xs text-muted-foreground">{t('비트', 'bit')}</span>
          <CommitInput aria-label={t('시작 비트', 'First bit')} className="w-10 border-input font-mono" disabled={!editable} value={String(bit.bit)} onCommit={(text) => { const value = small(text, 0, 15); if (value !== null) set(index, { bit: value }); }} />
          <span className="text-xs text-muted-foreground">{t('개수', 'width')}</span>
          <CommitInput aria-label={t('비트 개수', 'Width')} className="w-10 border-input font-mono" disabled={!editable} value={String(bit.width ?? 1)} onCommit={(text) => { const value = small(text, 1, 16); if (value !== null) set(index, { width: value }); }} />
          <CommitInput aria-label={t('값 이름', 'Value names')} className="min-w-40 flex-1 border-input" placeholder={t('값 이름: 0=정지, 1=자동', 'Value names: 0=off, 1=auto')} disabled={!editable} value={labels(bit)} onCommit={(text) => set(index, { labels: parse(text) })} />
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
          className="self-start"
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

