'use client';

import { cn } from 'cn';
import { PanelRightIcon, PlusIcon, Redo2Icon, SaveIcon, Trash2Icon, Undo2Icon } from 'lucide-react';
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
import { addressHelp } from '@/lib/protocol-text';
import { familyOf, MODBUS, useProtocols } from '@/lib/protocols';
import { AREAS, type BaseMap, type Device, type Issue, isVariant, type MapDetails, type Notation, NOTATIONS, ORDERS, ORDERS16, type Order, type Point, type PointView, TYPES } from '@/lib/types';

// 행을 다시 그리지 않도록 열 구성은 문자열 하나로 넘긴다
const COLUMNS = {
  modbus: 'grid-cols-[72px_88px_minmax(110px,1.4fr)_78px_76px_60px_52px_minmax(100px,1fr)]',
  memory: 'grid-cols-[minmax(110px,1fr)_minmax(110px,1.4fr)_78px_76px_60px_52px_minmax(100px,1fr)]',
  tag: 'grid-cols-[minmax(170px,1.8fr)_minmax(110px,1.4fr)_78px_60px_52px_minmax(100px,1fr)]',
};
type Layout = keyof typeof COLUMNS;

const ROW = 30;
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
  const frame = useRef<HTMLDivElement>(null);
  // 빈 맵에는 칸이 없어 바탕에 초점을 두어야 바로 붙여넣을 수 있다
  useEffect(() => {
    if (editable && !map?.points.length) frame.current?.focus();
  }, []);
  const focusRow = useRef<{ row: number; column: string } | null>(null);
  const [panel, setPanel] = useState(() => window.innerWidth >= 1100);
  const [tab, setTab] = useState<'point' | 'map'>('point');
  const [source, setSource] = useState<string | null>(null);
  const [pasted, setPasted] = useState<string | null>(null);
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

  const running = props.devices.filter((device) => device.running && device.config.map === details.map.id);
  const live = running.find((device) => device.config.id === source) ?? running[0];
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
  const failRef = useRef(props.fail);
  useEffect(() => {
    failRef.current = props.fail;
  });
  const reject = useCallback((reason: string): false => {
    failRef.current(reason);
    return false;
  }, []);
  /** 읽지 못한 입력이 남아 있으면 저장하지 않고 그 칸으로 간다 */
  const save = () => {
    const cell = grid.current?.querySelector<HTMLInputElement>('[data-rejected]');
    if (cell) cell.focus();
    else props.onSave(false);
  };

  useEffect(() => {
    if (focusRow.current === null) return;
    const cell = grid.current?.querySelector<HTMLInputElement>(`[data-row="${focusRow.current.row}"] [data-column="${focusRow.current.column}"]`);
    if (!cell) return;
    cell.focus();
    cell.select();
    focusRow.current = null;
  });

  const add = () => {
    if (!map) return;
    const at = map.points.length ? Math.min(row, map.points.length - 1) + 1 : 0;
    update((map) => ({ ...map, points: map.points.toSpliced(at, 0, nextPoint(map.points, map.points[at - 1], modbus)) }));
    setRow(at);
    focusRow.current = { row: at, column: modbus ? 'name' : 'address' };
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
    } else if (event.key === 'Tab' && !command && input.dataset.column === (event.shiftKey ? 'address' : 'unit')) {
      // 다음 행이 아직 그려지지 않았어도 표 밖으로 나가지 않게 한다
      const target = row + (event.shiftKey ? -1 : 1);
      if (target < 0 || target >= map!.points.length) return;
      event.preventDefault();
      focusRow.current = { row: target, column: event.shiftKey ? 'unit' : 'address' };
      setRow(target);
      reveal(target);
    } else if (['ArrowDown', 'ArrowUp', 'Enter'].includes(event.key) && input.dataset.column && input instanceof HTMLInputElement) {
      const target = row + (event.key === 'ArrowUp' ? -1 : 1);
      if (target < 0 || target >= map!.points.length) return;
      event.preventDefault();
      // 화면 밖의 행은 아직 없으므로 고른 뒤 다시 그려질 때 초점을 옮긴다
      focusRow.current = { row: target, column: input.dataset.column };
      setRow(target);
      reveal(target);
    }
  };

  const onPaste = (event: React.ClipboardEvent) => {
    const text = event.clipboardData.getData('text');
    if (!editable || !map || !/\t|\n./.test(text)) return;
    event.preventDefault();
    const { points, skipped } = parsePaste(text, map.notation, map.points, modbus);
    if (points.length) update((map) => ({ ...map, points: [...map.points, ...points] }));
    (skipped ? setPasted : say)(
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
    <div className="flex h-full flex-col outline-none" tabIndex={-1} ref={frame} onKeyDown={onKeyDown} onPaste={onPaste}>
      <div className="flex min-h-10 flex-wrap items-center gap-2 border-b px-3 py-1">
        {editable && (
          <>
            <Button size="sm" variant="outline" onClick={add}>
              <PlusIcon />
              {t('항목 추가', 'Add point')}
            </Button>
            <Button size="sm" variant="ghost" disabled={!point} onClick={remove}>
              <Trash2Icon />
              {t('항목 삭제', 'Delete point')}
            </Button>
            <Button size="sm" variant="ghost" disabled={map.points.length < 2} onClick={() => update((map) => ({ ...map, points: sortPoints(map.points) }))}>
              {t('주소순 정렬', 'Sort by address')}
            </Button>
          </>
        )}
        {running.length > 1 && live && (
          <label className="flex items-center gap-2 text-xs text-muted-foreground">
            {t('현재값을 볼 기기', 'Live values from')}
            <Select className="w-40 text-foreground" value={live.config.id} onChange={setSource} options={running.map(({ config }) => ({ value: config.id, label: config.name }))} />
          </label>
        )}
        <div className="ml-auto flex items-center gap-1.5">
          <Button size="sm" variant="ghost" aria-pressed={panel} onClick={() => setPanel(!panel)}>
            <PanelRightIcon />
            {panel ? t('상세 닫기', 'Hide details') : t('상세 열기', 'Show details')}
          </Button>
          {editable ? (
            <>
              <Button variant="ghost" size="icon-sm" disabled={!draft.past.length} aria-label={t('되돌리기', 'Undo')} title={t('되돌리기', 'Undo')} onClick={() => onDraft(undo)}>
                <Undo2Icon />
              </Button>
              <Button variant="ghost" size="icon-sm" disabled={!draft.future.length} aria-label={t('다시 실행', 'Redo')} title={t('다시 실행', 'Redo')} onClick={() => onDraft(redo)}>
                <Redo2Icon />
              </Button>
              <Button size="sm" id="save-map" disabled={!dirty || props.stale} onClick={save}>
                <SaveIcon />
                {t('저장', 'Save')}
              </Button>
            </>
          ) : (
            <Button size="sm" variant="outline" onClick={props.onDetach}>
              {t('독립 맵으로 바꾸기', 'Turn into its own map')}
            </Button>
          )}
        </div>
      </div>

      <div className="flex min-h-0 flex-1 flex-col min-[1100px]:flex-row">
      <div className="flex min-h-0 min-w-0 flex-1 flex-col">
      <div className="flex flex-col gap-2 px-3 pt-2 empty:hidden">
        {pasted && (
          <Note action={<Button size="sm" variant="ghost" onClick={() => setPasted(null)}>{t('닫기', 'Dismiss')}</Button>}>{pasted}</Note>
        )}
        {!modbus && family[0] && (
          <details className="text-xs text-muted-foreground">
            <summary className="cursor-pointer">
              {t('주소 예', 'Addresses')} <span className="font-mono text-foreground">{family[0].examples.join('  ')}</span>
            </summary>
            <p className="mt-1 text-foreground select-text">{addressHelp(family[0], language)}</p>
          </details>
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

      <div ref={grid} className="min-h-0 flex-1 overflow-auto px-3 py-2" role="table" aria-label={t('항목', 'Points')}>
        {map.points.length === 0 && editable && (
          <p className="py-3 text-[13px] text-muted-foreground">
            {t('항목을 추가하거나, 스프레드시트에서 주소·이름·타입·배율·단위 열을 복사해 여기에 붙여넣으세요.', 'Add a point, or copy the columns address, name, type, scale and unit from a spreadsheet and paste them here.')}
          </p>
        )}
        <div role="row" className={cn('sticky -top-2 z-10 grid min-w-[640px] border-b bg-background py-1 text-xs text-muted-foreground', COLUMNS[layout])}>
          {[t('주소', 'Address'), ...(modbus ? [t('영역', 'Area')] : []), t('이름', 'Name'), t('타입', 'Type'), ...(memory ? [t('순서', 'Order')] : []), t('배율', 'Scale'), t('단위', 'Unit'), live ? t('현재값', 'Live value') : t('값 생성', 'Generated')].map((label, index) => (
            <span key={index} role="columnheader" className="px-1.5">
              {label}
            </span>
          ))}
        </div>
        <div className="relative min-w-[640px]" style={{ height: map.points.length * ROW }}>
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
              onReject={reject}
            />
          ))}
        </div>
      </div>

      </div>
      {panel && (
        <aside className="flex max-h-[50%] shrink-0 flex-col border-t bg-card min-[1100px]:max-h-none min-[1100px]:w-72 min-[1100px]:border-t-0 min-[1100px]:border-l" aria-label={t('상세', 'Details')}>
          <div className="flex h-9 shrink-0 items-center border-b px-1">
            {(['point', 'map'] as const).map((value) => (
              <button key={value} aria-pressed={tab === value} className={cn('h-full px-3 text-[13px] outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset', tab === value ? 'font-semibold shadow-[inset_0_-2px_0_var(--primary)]' : 'text-muted-foreground')} onClick={() => setTab(value)}>
                {value === 'point' ? t('항목', 'Point') : t('맵 설정', 'Map settings')}
              </button>
            ))}
          </div>
          <div className="min-h-0 overflow-auto p-3">
            {tab === 'map' ? (
              <div className="grid grid-cols-2 gap-3 min-[1100px]:grid-cols-1">
                <Field label={t('이름', 'Name')}>
                  <CommitInput className="border-input" disabled={!editable} value={map.name} onCommit={(name) => void (name.trim() && update((map) => ({ ...map, name: name.trim() })))} />
                </Field>
                {modbus && (
                  <Field label={t('주소 표기', 'Address style')}>
                    <Select disabled={!editable} value={map.notation} options={NOTATIONS.map((value) => ({ value, label: notationName(value, t) }))} onChange={(notation) => update((map) => ({ ...map, notation }))} />
                  </Field>
                )}
                {memory && (
                  <>
                    <Field label={t('32·64비트 순서', '32/64-bit order')}>
                      <Select disabled={!editable} value={map.order} options={ORDERS} onChange={(order) => update((map) => ({ ...map, order }))} />
                    </Field>
                    <Field label={t('16비트 순서', '16-bit order')}>
                      <Select disabled={!editable} value={map.order16 ?? 'AB'} options={ORDERS16} onChange={(order16) => update((map) => ({ ...map, order16 }))} />
                    </Field>
                    <Field label={t('없는 주소를 읽으면', 'Unmapped addresses')}>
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
                <p className="text-xs text-muted-foreground select-text">maps/{map.id}.yaml</p>
              </div>
            ) : point ? (
              <Inspector key={`${row}:${point.name}`} point={point} editable={editable} memory={memory} view={live ? views[point.name] : undefined} device={live} onChange={(fields) => setPoint(row, fields)} fail={props.fail} />
            ) : (
              <p className="text-[13px] text-muted-foreground">{t('항목을 고르면 설정이 보입니다.', 'Choose a point to see its settings.')}</p>
            )}
          </div>
        </aside>
      )}
      </div>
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
  onReject,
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
  /** 이유를 알리고 false 를 돌려주어 입력이 칸에 남게 한다 */
  onReject: (reason: string) => false;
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
      className={cn('absolute inset-x-0 grid items-center border-b border-border/60', COLUMNS[layout], problem && 'bg-destructive/10', selected && 'picked')}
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
          if (!parsed) return onReject(`cannot read address "${text}"`);
          set(parsed);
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
            if (!text.trim() || !Number.isFinite(scale) || scale === 0) return onReject(`cannot read scale "${text}"`);
            set({ scale });
          }}
        />
      ) : (
        <span />
      )}
      <CommitInput data-column="unit" aria-label={t('단위', 'Unit')} disabled={!editable} value={point.unit ?? ''} onCommit={(unit) => set({ unit: unit.trim() })} />
      {text === undefined ? <span className="truncate px-1.5 text-xs text-muted-foreground">{sourceText(point.source, t)}</span> : <span className="truncate px-1.5 font-mono text-[13px]">{text}</span>}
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
