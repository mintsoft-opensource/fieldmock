'use client';

import { cn } from 'cn';
import { PlusIcon, Redo2Icon, SaveIcon, Trash2Icon, Undo2Icon } from 'lucide-react';
import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { CommitInput, Empty, Field, Note, Select } from '@/components/common';
import { Inspector, sourceText } from '@/components/Inspector';
import { Button } from '@/components/ui/button';
import { formatAddress, parseAddress } from '@/lib/address';
import { call } from '@/lib/api';
import { change, type Draft, isBitArea, isDirty, isMultiWord, isNumeric, nextPoint, parsePaste, redo, sortPoints, tidyPoint, undo } from '@/lib/edit';
import { explain, issueText } from '@/lib/messages';
import { usePoll } from '@/lib/poll';
import { usePreferences } from '@/lib/preferences';
import { familyOf, MODBUS, useProtocols } from '@/lib/protocols';
import { AREAS, type BaseMap, type Device, type Issue, isVariant, type MapDetails, type Notation, NOTATIONS, ORDERS, ORDERS16, type Order, type Point, type PointView, TYPES } from '@/lib/types';

// 행을 다시 그리지 않도록 열 구성은 문자열 하나로 넘긴다
const COLUMNS = {
  modbus: 'grid-cols-[84px_100px_minmax(120px,1.4fr)_92px_84px_76px_64px_minmax(90px,1fr)_minmax(96px,1fr)]',
  memory: 'grid-cols-[minmax(150px,1.2fr)_minmax(120px,1.4fr)_92px_84px_76px_64px_minmax(90px,1fr)_minmax(96px,1fr)]',
  tag: 'grid-cols-[minmax(200px,1.8fr)_minmax(120px,1.4fr)_92px_76px_64px_minmax(90px,1fr)_minmax(96px,1fr)]',
};
type Layout = keyof typeof COLUMNS;

const ROW = 29;
const OVERSCAN = 8;

export function Editor(props: {
  details: MapDetails;
  draft: Draft | undefined;
  devices: Device[];
  stale: boolean;
  onDraft: (update: (draft: Draft) => Draft) => void;
  onSave: (force: boolean) => void;
  onRevert: () => void;
  onDetach: () => void;
  say: (text: string) => void;
  fail: (error: unknown) => void;
}) {
  const { t, language } = usePreferences();
  const { details, draft, onDraft, say } = props;
  const map = draft?.map ?? details.resolved;
  const editable = !!draft;
  const modbus = familyOf(map) === MODBUS;
  const family = useProtocols().filter((protocol) => protocol.family === familyOf(map));
  const memory = modbus || !!family[0]?.memory;
  const layout: Layout = modbus ? 'modbus' : memory ? 'memory' : 'tag';
  const [row, setRow] = useState(0);
  const [checked, setChecked] = useState<{ map: BaseMap; issues: Issue[] } | null>(null);
  const [views, setViews] = useState<Record<string, PointView>>({});
  const grid = useRef<HTMLDivElement>(null);
  const focusRow = useRef<number | null>(null);
  const [view, setView] = useState({ top: 0, height: 800 });
  useEffect(() => {
    const element = grid.current;
    if (!element) return;
    const measure = () => setView({ top: element.scrollTop, height: element.clientHeight });
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    element.addEventListener('scroll', measure, { passive: true });
    return () => {
      observer.disconnect();
      element.removeEventListener('scroll', measure);
    };
  }, [map === null]);
  /** 가상 스크롤이라 화면 밖의 행은 DOM 에 없다 */
  const reveal = (index: number) => {
    const element = grid.current;
    if (!element) return;
    const top = index * ROW;
    if (top < element.scrollTop || top > element.scrollTop + element.clientHeight - ROW * 3) element.scrollTop = Math.max(0, top - element.clientHeight / 2);
  };

  useEffect(() => {
    if (!draft) return;
    const map = draft.map;
    let current = true;
    const timer = setTimeout(() => {
      call<MapDetails>('check_map', { map }).then(
        (result) => current && setChecked({ map, issues: result.issues }),
        () => {},
      );
    }, 150);
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [draft]);
  const issues = useMemo(() => (draft ? (checked?.issues ?? []) : details.issues), [draft, checked, details]);

  const live = props.devices.find((device) => device.running && device.config.map === details.map.id);
  usePoll(
    async () => {
      if (!live) return;
      const { points } = await call<{ points: PointView[] }>('read_points', { id: live.config.id });
      setViews(Object.fromEntries(points.map((point) => [point.name, point])));
    },
    500,
    !!live,
  );

  const update = useCallback((edit: (map: BaseMap) => BaseMap) => onDraft((draft) => change(draft, edit(draft.map))), [onDraft]);
  // Editor 가 매번 새 onDraft 를 받아도 행이 다시 그려지지 않게 한다
  const updateRef = useRef(update);
  useEffect(() => {
    updateRef.current = update;
  });
  const setPoint = useCallback((index: number, fields: Partial<Point>) => {
    updateRef.current((map) => ({ ...map, points: map.points.map((point, at) => (at === index ? tidyPoint({ ...point, ...fields }) : point)) }));
  }, []);
  const select = useCallback((index: number) => setRow(index), []);

  useEffect(() => {
    if (focusRow.current === null) return;
    grid.current?.querySelector<HTMLInputElement>(`[data-row="${focusRow.current}"] [data-column="${modbus ? 'name' : 'address'}"]`)?.select();
    focusRow.current = null;
  });

  const add = () => {
    if (!map) return;
    const at = map.points.length ? Math.min(row, map.points.length - 1) + 1 : 0;
    update((map) => ({ ...map, points: map.points.toSpliced(at, 0, nextPoint(map.points, map.points[at - 1], modbus)) }));
    setRow(at);
    focusRow.current = at;
    reveal(at);
  };
  const remove = () => {
    update((map) => ({ ...map, points: map.points.toSpliced(row, 1) }));
    setRow(Math.max(0, row - 1));
  };

  const onKeyDown = (event: React.KeyboardEvent) => {
    if (!editable || event.nativeEvent.isComposing) return;
    const command = event.metaKey || event.ctrlKey;
    const input = event.target as HTMLElement;
    if (command && event.code === 'KeyS') {
      event.preventDefault();
      // 입력 중인 칸을 먼저 반영한 뒤 저장한다
      if (input instanceof HTMLInputElement) input.blur();
      setTimeout(() => document.getElementById('save-map')?.click());
    } else if (command && event.code === 'KeyZ') {
      event.preventDefault();
      onDraft(event.shiftKey ? redo : undo);
    } else if (['ArrowDown', 'ArrowUp', 'Enter'].includes(event.key) && input.dataset.column && input instanceof HTMLInputElement) {
      const target = row + (event.key === 'ArrowUp' ? -1 : 1);
      const next = grid.current?.querySelector<HTMLInputElement>(`[data-row="${target}"] [data-column="${input.dataset.column}"]`);
      if (next) {
        event.preventDefault();
        next.focus();
        next.select();
      }
    }
  };

  const onPaste = (event: React.ClipboardEvent) => {
    const text = event.clipboardData.getData('text');
    if (!editable || !map || !/\t|\n./.test(text)) return;
    event.preventDefault();
    const { points, skipped } = parsePaste(text, map.notation, map.points, modbus);
    if (points.length) update((map) => ({ ...map, points: [...map.points, ...points] }));
    say(
      t(`${points.length}개 항목을 붙여넣었습니다`, `Pasted ${points.length} points`) +
        (skipped ? t(`. ${skipped}줄은 읽지 못했습니다 (주소, 이름, 타입, 배율, 단위 순서)`, `. ${skipped} rows were not readable (address, name, type, scale, unit)`) : ''),
    );
  };

  const badRows = useMemo(() => {
    const rows = new Map<number, string>();
    for (const issue of issues) for (const index of issue.rows) rows.set(index, [rows.get(index), issueText(issue, language)].filter(Boolean).join('\n'));
    return rows;
  }, [issues, language]);

  const settings = useMemo(() => ({ notation: map?.notation ?? 'zero', order: map?.order ?? 'ABCD', order16: map?.order16 }), [map?.notation, map?.order, map?.order16]);

  if (!map) return <Empty title={t('이 맵을 만들 수 없습니다', 'This map cannot be built')}>{details.error && explain(details.error, language)}</Empty>;

  const doc = details.map;
  const point = map.points[row];
  const dirty = draft && isDirty(draft);
  const first = Math.max(0, Math.floor(view.top / ROW) - OVERSCAN);
  const last = Math.min(map.points.length, Math.ceil((view.top + view.height) / ROW) + OVERSCAN);
  const shown = Array.from({ length: Math.max(0, last - first) }, (_, at) => first + at);
  // 고른 행은 화면 밖에 있어도 남겨 둔다. 없애면 입력하던 내용이 사라진다
  if (row < map.points.length && (row < first || row >= last)) shown.push(row);

  return (
    <div className="flex h-full flex-col" onKeyDown={onKeyDown}>
      <div className="flex flex-wrap items-end gap-3 border-b px-3 py-2">
        <Field label={t('이름', 'Name')} className="w-56">
          <CommitInput className="border-input" disabled={!editable} value={map.name} onCommit={(name) => void (name.trim() && update((map) => ({ ...map, name: name.trim() })))} />
        </Field>
        {modbus && (
          <Field label={t('주소 표기', 'Address style')} className="w-36">
            <Select
              disabled={!editable}
              value={map.notation}
              options={NOTATIONS.map((value) => ({ value, label: notationName(value, t) }))}
              onChange={(notation) => update((map) => ({ ...map, notation }))}
            />
          </Field>
        )}
        {memory && (
          <>
            <Field label={t('32·64비트 순서', '32/64-bit order')} className="w-28">
              <Select disabled={!editable} value={map.order} options={ORDERS} onChange={(order) => update((map) => ({ ...map, order }))} />
            </Field>
            <Field label={t('16비트 순서', '16-bit order')} className="w-24">
              <Select disabled={!editable} value={map.order16 ?? 'AB'} options={ORDERS16} onChange={(order16) => update((map) => ({ ...map, order16 }))} />
            </Field>
            <Field label={t('없는 주소를 읽으면', 'Unmapped addresses')} className="w-40">
              <Select
                disabled={!editable}
                value={map.unmapped}
                options={[
                  { value: 'error', label: modbus ? t('오류 응답 (02)', 'Error reply (02)') : t('오류 응답', 'Error reply') },
                  { value: 'zero', label: t('0 으로 응답', 'Reply with 0') },
                ]}
                onChange={(unmapped) => update((map) => ({ ...map, unmapped }))}
              />
            </Field>
          </>
        )}
        <div className="flex-1" />
        {editable ? (
          <div className="flex items-center gap-1.5">
            <Button variant="ghost" size="icon" disabled={!draft.past.length} aria-label={t('되돌리기', 'Undo')} onClick={() => onDraft(undo)}>
              <Undo2Icon />
            </Button>
            <Button variant="ghost" size="icon" disabled={!draft.future.length} aria-label={t('다시 실행', 'Redo')} onClick={() => onDraft(redo)}>
              <Redo2Icon />
            </Button>
            <Button id="save-map" disabled={!dirty || props.stale} onClick={() => props.onSave(false)}>
              <SaveIcon />
              {t('저장', 'Save')}
            </Button>
          </div>
        ) : (
          <Button variant="outline" onClick={props.onDetach}>
            {t('독립 맵으로 바꾸기', 'Turn into its own map')}
          </Button>
        )}
      </div>

      <div className="flex flex-col gap-2 px-3 pt-2 empty:hidden">
        {!modbus && family[0] && (
          <p className="text-xs text-muted-foreground">
            <span className="text-foreground">{family.map((protocol) => protocol.name).join(' · ')}</span> {t('주소', 'addresses')}: <span className="font-mono select-text">{family[0].address}</span>
            {family[0].examples.length > 0 && (
              <>
                {' '}
                {t('예', 'e.g.')} <span className="font-mono text-foreground select-text">{family[0].examples.join('  ')}</span>
              </>
            )}
          </p>
        )}
        {isVariant(doc) && (
          <Note tone="info">
            {t(`${doc.base} 에 다음 변경을 적용한 변형입니다. 기준 맵을 고치면 함께 바뀝니다: `, `A variant of ${doc.base}. It follows changes to the base map: `)}
            <span className="font-mono text-foreground">{doc.ops.map(opText).join(', ')}</span>
          </Note>
        )}
        {props.stale && (
          <Note
            action={
              <>
                <Button size="sm" variant="outline" onClick={props.onRevert}>
                  {t('바뀐 파일 쓰기', 'Use the changed file')}
                </Button>
                <Button size="sm" variant="outline" onClick={() => props.onSave(true)}>
                  {t('내 편집으로 덮어쓰기', 'Overwrite with my edits')}
                </Button>
              </>
            }
          >
            {t('편집하는 동안 이 맵 파일이 다른 곳에서 바뀌었습니다.', 'This map file was changed elsewhere while you were editing.')}
          </Note>
        )}
        {issues.length > 0 && (
          <Note tone="error">
            {t('고치기 전에는 기기를 실행할 수 없습니다. ', 'Devices cannot run until this is fixed. ')}
            {issues.slice(0, 3).map((issue, index) => (
              <button key={index} className="mr-2 text-left underline underline-offset-2" onClick={() => {
                  const at = issue.rows[0];
                  if (at === undefined) return;
                  setRow(at);
                  reveal(at);
                }}>
                {map.points[issue.rows[0] ?? -1]?.name} {issueText(issue, language)}
              </button>
            ))}
            {issues.length > 3 && t(`외 ${issues.length - 3}개`, `and ${issues.length - 3} more`)}
          </Note>
        )}
      </div>

      <div ref={grid} className="min-h-0 flex-1 overflow-auto px-3 py-2" onPaste={onPaste} role="table" aria-label={t('항목', 'Points')}>
        <div role="row" className={cn('sticky -top-2 z-10 grid min-w-[880px] border-b bg-background py-1 text-xs text-muted-foreground', COLUMNS[layout])}>
          {[t('주소', 'Address'), ...(modbus ? [t('영역', 'Area')] : []), t('이름', 'Name'), t('타입', 'Type'), ...(memory ? [t('순서', 'Order')] : []), t('배율', 'Scale'), t('단위', 'Unit'), t('값 생성', 'Generated'), live ? t('현재값', 'Live value') : ''].map((label, index) => (
            <span key={index} role="columnheader" className="px-1.5">
              {label}
            </span>
          ))}
        </div>
        <div className="relative min-w-[880px]" style={{ height: map.points.length * ROW }}>
          {shown.map((index) => (
            <Row
              key={index}
              index={index}
              point={map.points[index]!}
              map={settings}
              layout={layout}
              selected={index === row}
              editable={editable}
              problem={badRows.get(index)}
              text={live ? views[map.points[index]!.name]?.text : undefined}
              onSelect={select}
              onChange={setPoint}
            />
          ))}
        </div>
        {editable && (
          <div className="flex gap-1.5 py-2">
            <Button size="sm" variant="outline" onClick={add}>
              <PlusIcon />
              {t('항목 추가', 'Add point')}
            </Button>
            <Button size="sm" variant="ghost" disabled={!point} onClick={remove}>
              <Trash2Icon />
              {t('선택 항목 삭제', 'Delete selected')}
            </Button>
            <Button size="sm" variant="ghost" disabled={map.points.length < 2} onClick={() => update((map) => ({ ...map, points: sortPoints(map.points) }))}>
              {t('주소순 정렬', 'Sort by address')}
            </Button>
          </div>
        )}
      </div>

      {point && (
        <Inspector
          key={`${row}:${point.name}`}
          point={point}
          editable={editable}
          memory={memory}
          view={live ? views[point.name] : undefined}
          device={live}
          onChange={(fields) => setPoint(row, fields)}
          fail={props.fail}
        />
      )}
    </div>
  );
}

const Row = memo(function Row({
  index,
  point,
  map,
  layout,
  selected,
  editable,
  problem,
  text,
  onSelect,
  onChange,
}: {
  index: number;
  point: Point;
  map: Pick<BaseMap, 'notation' | 'order' | 'order16'>;
  layout: Layout;
  selected: boolean;
  editable: boolean;
  problem: string | undefined;
  text: string | undefined;
  onSelect: (index: number) => void;
  onChange: (index: number, fields: Partial<Point>) => void;
}) {
  const { t } = usePreferences();
  const set = (fields: Partial<Point>) => onChange(index, fields);
  const orders: readonly Order[] = isMultiWord(point.type) ? ORDERS : ORDERS16;
  const fallback = isMultiWord(point.type) ? map.order : (map.order16 ?? 'AB');
  const hasOrder = point.type !== 'bool' && point.type !== 'int8' && point.type !== 'uint8';
  return (
    <div
      role="row"
      data-row={index}
      title={problem}
      onFocus={() => onSelect(index)}
      onClick={() => onSelect(index)}
      style={{ top: index * ROW, height: ROW }}
      className={cn('absolute inset-x-0 grid items-center border-b border-border/60', COLUMNS[layout], selected && 'bg-muted/60', problem && 'bg-destructive/10')}
    >
      <CommitInput
        data-column="address"
        aria-label={t('주소', 'Address')}
        aria-invalid={!!problem}
        className="font-mono"
        disabled={!editable}
        value={layout === 'modbus' ? formatAddress(point.area, point.address, map.notation) : (point.at ?? '')}
        onCommit={(text) => {
          if (layout !== 'modbus') return set({ at: text.trim() });
          const parsed = parseAddress(text, map.notation);
          if (parsed) set(parsed);
        }}
      />
      {layout === 'modbus' && <Pick label={t('영역', 'Area')} disabled={!editable} value={point.area} options={AREAS.map((area) => [area, areaName(area, t)])} onChange={(area) => set({ area: area as Point['area'] })} />}
      <CommitInput data-column="name" aria-label={t('이름', 'Name')} disabled={!editable} value={point.name} onCommit={(name) => set({ name: name.trim() })} />
      <Pick label={t('타입', 'Type')} disabled={!editable || isBitArea(point)} value={point.type} options={TYPES.map((type) => [type, type])} onChange={(type) => set({ type: type as Point['type'] })} />
      {layout === 'tag' ? null : hasOrder ? (
        <Pick
          label={t('순서', 'Order')}
          disabled={!editable}
          muted={!point.order}
          value={point.order ?? ''}
          options={[['', `(${fallback})`], ...orders.map((order): [string, string] => [order, order])]}
          onChange={(order) => set({ order: (order || undefined) as Order | undefined })}
        />
      ) : (
        <span />
      )}
      {isNumeric(point.type) ? (
        <CommitInput
          data-column="scale"
          aria-label={t('배율', 'Scale')}
          className="font-mono"
          disabled={!editable}
          value={String(point.scale ?? 1)}
          onCommit={(text) => {
            const scale = Number(text);
            if (text.trim() && Number.isFinite(scale) && scale !== 0) set({ scale });
          }}
        />
      ) : (
        <span />
      )}
      <CommitInput data-column="unit" aria-label={t('단위', 'Unit')} disabled={!editable} value={point.unit ?? ''} onCommit={(unit) => set({ unit: unit.trim() })} />
      <span className="truncate px-1.5 text-xs text-muted-foreground">{sourceText(point.source, t)}</span>
      <span className="truncate px-1.5 font-mono text-[13px] tabular-nums">{text !== undefined && `${text} ${point.unit ?? ''}`}</span>
    </div>
  );
});

function Pick({ label, value, options, onChange, disabled, muted }: { label: string; value: string; options: [string, string][]; onChange: (value: string) => void; disabled?: boolean; muted?: boolean }) {
  return (
    <select aria-label={label} className={cn('cell appearance-none', muted && 'text-muted-foreground')} disabled={disabled} value={value} onChange={(event) => onChange(event.target.value)}>
      {options.map(([value, text]) => (
        <option key={value} value={value} className="bg-[Canvas] text-[CanvasText]">
          {text}
        </option>
      ))}
    </select>
  );
}

type Translate = (ko: string, en: string) => string;

export function notationName(notation: Notation, t: Translate): string {
  return { modicon: t('40001 형식', '40001 style'), zero: t('0부터 시작', 'From 0'), one: t('1부터 시작', 'From 1'), hex: t('16진수 (0부터)', 'Hex (from 0)') }[notation];
}

export function areaName(area: Point['area'], t: Translate): string {
  return { holding: 'Holding', input: 'Input', coil: t('코일', 'Coil'), discrete: t('접점 입력', 'Discrete') }[area];
}

function opText(op: { op: string; [field: string]: unknown }): string {
  const names = Array.isArray(op.points) && op.points.length ? ` (${op.points.join(', ')})` : '';
  const main = { shift: `${Number(op.by) > 0 ? '+' : ''}${op.by}`, scale: `×${op.times}`, remove: '−' }[op.op] ?? `${op.from ? `${op.from}→` : ''}${op.to}`;
  return `${op.op} ${main}${names}`;
}
