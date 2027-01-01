'use client';

import { useState } from 'react';
import { FormDialog, FormRow, Select } from '@/components/common';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { formatAddress, parseAddress } from '@/lib/address';
import { call } from '@/lib/api';
import { isBitArea, isMultiWord, isNumeric, tidyPoint } from '@/lib/edit';
import { issueText } from '@/lib/messages';
import { usePreferences } from '@/lib/preferences';
import { type BaseMap, type Issue, ORDERS, ORDERS16, type Order, type Point, TYPES } from '@/lib/types';

/** 항목 하나를 창에서 고치거나 만든다. 문제가 있으면 닫지 않고 까닭을 보인다 */
export function PointDialog({ map, index, point, onApply, onClose }: { map: BaseMap; /** 새 항목이면 null */ index: number | null; point: Point; onApply: (point: Point) => void; onClose: () => void }) {
  const { t, language } = usePreferences();
  const [form, setForm] = useState(point);
  const [address, setAddress] = useState(formatAddress(point.area, point.address, map.notation));
  const [scale, setScale] = useState(String(point.scale ?? 1));
  const [length, setLength] = useState(String(point.length ?? 16));
  const [errors, setErrors] = useState<string[]>([]);
  const set = (fields: Partial<Point>) => setForm((form) => ({ ...form, ...fields }));
  const shape = tidyPoint(form);
  const wide = isMultiWord(shape.type);
  const ordered = !['bool', 'int8', 'uint8'].includes(shape.type);

  const apply = async () => {
    const parsed = parseAddress(address, map.notation);
    if (!parsed) return setErrors([issueText({ code: 'at', rows: [], message: address, detail: address } as Issue, language)]);
    const made = tidyPoint({
      ...form,
      name: form.name.trim(),
      area: parsed.area ?? form.area,
      address: parsed.address,
      scale: scale.trim() ? Number(scale) : 1,
      length: Number(length),
    });
    if (made.scale === 1) delete made.scale;
    if (made.scale !== undefined && !(Number.isFinite(made.scale) && made.scale !== 0)) return setErrors([issueText({ code: 'scale', rows: [], message: scale } as unknown as Issue, language)]);
    if (made.length !== undefined && !(Number.isInteger(made.length) && made.length > 0 && made.length <= 250)) return setErrors([issueText({ code: 'length', rows: [], message: length } as unknown as Issue, language)]);
    const at = index ?? map.points.length;
    try {
      const checked = await call<{ issues: Issue[] }>('check_map', { map: { ...map, points: map.points.toSpliced(at, 1, made) } });
      const mine = checked.issues.filter(({ rows }) => rows.includes(at));
      if (mine.length) return setErrors(mine.map((issue) => issueText(issue, language)));
    } catch (error) {
      return setErrors([String(error)]);
    }
    onApply(made);
    onClose();
  };

  return (
    <FormDialog
      className="sm:max-w-lg"
      title={index === null ? t('항목 추가', 'Add point') : t('항목 수정', 'Edit point')}
      onClose={onClose}
      footer={
        <>
          <Button variant="outline" onClick={onClose}>
            {t('취소', 'Cancel')}
          </Button>
          <Button type="submit" form="point">
            {index === null ? t('항목 추가', 'Add point') : t('적용', 'Apply')}
          </Button>
        </>
      }
    >
      <form
        id="point"
        className="flex flex-col gap-3"
        onSubmit={(event) => {
          event.preventDefault();
          void apply();
        }}
      >
        <FormRow label={t('이름', 'Name')}>
          <Input autoFocus value={form.name} onChange={(event) => set({ name: event.target.value })} />
        </FormRow>
        <FormRow label={t('주소', 'Address')}>
          <Input className="digits" value={address} onChange={(event) => setAddress(event.target.value)} />
        </FormRow>
        {!isBitArea(form) && (
          <FormRow label={t('타입', 'Type')}>
            <Select value={form.type} options={TYPES} onChange={(type) => set({ type })} />
          </FormRow>
        )}
        {shape.type === 'string' && (
          <FormRow label={t('바이트 길이', 'Bytes')}>
            <Input className="digits" inputMode="numeric" value={length} onChange={(event) => setLength(event.target.value)} />
          </FormRow>
        )}
        {(shape.type === 'int8' || shape.type === 'uint8') && (
          <FormRow label={t('바이트 위치', 'Byte')}>
            <Select
              value={form.byte ?? 'low'}
              options={[
                { value: 'high', label: t('상위', 'High') },
                { value: 'low', label: t('하위', 'Low') },
              ]}
              onChange={(byte) => set({ byte })}
            />
          </FormRow>
        )}
        {ordered && (
          <FormRow label={t('순서', 'Order')}>
            <Select value={shape.order ?? ''} options={[{ value: '' as const, label: `(${wide ? map.order : (map.order16 ?? 'AB')})` }, ...(wide ? ORDERS : ORDERS16).map((order: Order) => ({ value: order, label: order }))]} onChange={(order) => set({ order: order || undefined })} />
          </FormRow>
        )}
        {isNumeric(shape.type) && (
          <FormRow label={t('배율', 'Scale')}>
            <Input className="digits" inputMode="decimal" value={scale} onChange={(event) => setScale(event.target.value)} />
          </FormRow>
        )}
        <FormRow label={t('단위', 'Unit')}>
          <Input value={form.unit ?? ''} onChange={(event) => set({ unit: event.target.value || undefined })} />
        </FormRow>
        <FormRow label={t('설명', 'Description')}>
          <Input value={form.description ?? ''} onChange={(event) => set({ description: event.target.value || undefined })} />
        </FormRow>
        {(form.area === 'holding' || form.area === 'coil') && (
          <FormRow label={t('클라이언트 쓰기', 'Client writes')}>
            <Select
              value={form.access ?? 'rw'}
              options={[
                { value: 'rw', label: t('허용', 'Allowed') },
                { value: 'r', label: t('거부', 'Refused') },
              ]}
              onChange={(access) => set({ access })}
            />
          </FormRow>
        )}
        {errors.length > 0 && (
          <div role="alert" className="text-[13px] text-destructive">
            {errors.map((error) => (
              <p key={error}>{error}</p>
            ))}
          </div>
        )}
      </form>
    </FormDialog>
  );
}
