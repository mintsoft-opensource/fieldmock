'use client';

import { cn } from 'cn';
import { ArrowDownNarrowWideIcon, ChevronDownIcon, ChevronUpIcon, ClipboardPasteIcon, CopyIcon, CopyPlusIcon, Grid3x3Icon, ListIcon, PanelRightIcon, PlusIcon, Redo2Icon, SaveIcon, SlidersHorizontalIcon, Trash2Icon, Undo2Icon, XIcon } from 'lucide-react';
import { Fragment, memo, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { CommitInput, Empty, Note, Select } from '@/components/common';
import { areaName, Inspector, sourceText } from '@/components/Inspector';
import { Sheet } from '@/components/Sheet';
import { Button } from '@/components/ui/button';
import { RightClick } from '@/components/ui/context-menu';
import { Input } from '@/components/ui/input';
import { formatAddress, parseAddress } from '@/lib/address';
import { call } from '@/lib/api';
import { type Clip, copyText, pasteText, recall, shortcut } from '@/lib/clip';
import { change, type Draft, isBitArea, isDirty, isMultiWord, isNumeric, nextPoint, parsePaste, redo, sortPoints, tidyPoint, undo, uniqueName } from '@/lib/edit';
import { findPoints } from '@/lib/find';
import { composing } from '@/lib/keys';
import { explain, FIXES, issueName, issueText } from '@/lib/messages';
import { usePoll } from '@/lib/poll';
import { duplicatePoints } from '@/lib/sheet';
import type { Translate } from '@/lib/i18n';
import { usePreferences } from '@/lib/preferences';
import { addressHelp } from '@/lib/protocol-text';
import { familyOf, MODBUS, useProtocols } from '@/lib/protocols';
import { type Area, AREAS, type BaseMap, type Device, type Issue, isVariant, type MapDetails, type Notation, ORDERS, ORDERS16, type Order, type Point, type PointView, TYPES } from '@/lib/types';

// 행을 다시 그리지 않도록 열 구성은 문자열 하나로 넘긴다
const COLUMNS = {
  modbus: 'grid-cols-[70px_126px_minmax(96px,1.7fr)_minmax(104px,1fr)_76px_72px_70px_64px] @min-[780px]:grid-cols-[76px_126px_minmax(110px,1.7fr)_minmax(112px,1fr)_84px_80px_76px_68px]',
  memory: 'grid-cols-[minmax(100px,1fr)_minmax(96px,1.7fr)_minmax(104px,1fr)_76px_72px_70px_64px] @min-[780px]:grid-cols-[minmax(110px,1fr)_minmax(110px,1.7fr)_minmax(112px,1fr)_84px_80px_76px_68px]',
  tag: 'grid-cols-[minmax(140px,1.8fr)_minmax(100px,1.7fr)_minmax(104px,1fr)_76px_70px_64px] @min-[780px]:grid-cols-[minmax(170px,1.8fr)_minmax(110px,1.7fr)_minmax(112px,1fr)_84px_76px_68px]',
};
type Layout = keyof typeof COLUMNS;

/** 서버의 값을 아직 읽지 않았다. 그동안은 값 생성 설정 대신 빈칸을 보인다 */
const NONE: Record<string, PointView> = {};

/** 상세 칸이 열려 목록이 좁아지면 상세에 있는 열(순서·배율·단위, 더 좁으면 영역)을 숨겨 가로로 스크롤하지 않게 한다 */
const LEAN = {
  modbus:
    '@max-[692px]:grid-cols-[70px_110px_minmax(80px,1.7fr)_minmax(96px,1fr)_76px] @max-[692px]:[&>:nth-child(n+6)]:hidden @max-[460px]:grid-cols-[70px_minmax(80px,1.7fr)_minmax(96px,1fr)_76px] @max-[460px]:[&>:nth-child(2)]:hidden',
  memory: '@max-[692px]:grid-cols-[minmax(84px,1fr)_minmax(80px,1.7fr)_minmax(96px,1fr)_76px] @max-[692px]:[&>:nth-child(n+5)]:hidden',
  tag: '@max-[692px]:grid-cols-[minmax(84px,1.8fr)_minmax(80px,1.7fr)_minmax(96px,1fr)_76px] @max-[692px]:[&>:nth-child(n+5)]:hidden',
};

const ROW = 36;

/** 행에서 초점을 받을 수 있는 칸. 좁아서 숨긴 열은 뺀다 */
const cellsOf = (row: Element | null | undefined) => [...(row?.querySelectorAll<HTMLElement>('input:enabled, select:enabled') ?? [])].filter((cell) => cell.offsetParent);
const OVERSCAN = 8;
/** 시트 탭의 순서 */
export const SHEETS: Area[] = ['holding', 'input', 'coil', 'discrete'];

export function Editor(props: {
  details: MapDetails;
  draft: Draft | undefined;
  devices: Device[];
  stale: boolean;
  /** AI 창이 옆에 열려 자리가 좁은지 */
  onDraft: (update: (draft: Draft) => Draft) => void;
  /** 맵 전체를 복제한다 */
  onDuplicate: () => void;
  onSave: (force: boolean) => void;
  onRevert: () => void;
  /** 다른 화면에서 문제를 고치러 왔다 */
  fixing: boolean;
  onFixing: () => void;
  onMapSettings: () => void;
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
  const [sheet, setSheet] = useState(() => localStorage.getItem('sheet') === 'on');
  const asSheet = modbus && sheet;
  // 시트에서 빈 칸을 골랐다
  const [vacant, setVacant] = useState(false);
  const show = (sheet: boolean) => {
    setSheet(sheet);
    setVacant(false);
    localStorage.setItem('sheet', sheet ? 'on' : 'off');
  };
  const [checked, setChecked] = useState<{ map: BaseMap; issues: Issue[] } | null>(null);
  const [views, setViews] = useState(NONE);
  const grid = useRef<HTMLDivElement>(null);
  const frame = useRef<HTMLDivElement>(null);
  // 빈 맵에는 칸이 없어 바탕에 초점을 두어야 바로 붙여넣을 수 있다
  useEffect(() => {
    if (editable && !map?.points.length) frame.current?.focus();
  }, []);
  const focusRow = useRef<{ row: number; column: string } | null>(null);
  // 목록과 시트를 오가거나 맵을 바꿔도 사용자가 연 대로 둔다
  const [drawer, setDrawer] = useState(() => localStorage.getItem('details') === 'on');
  const openDrawer = (open: boolean) => {
    setDrawer(open);
    localStorage.setItem('details', open ? 'on' : 'off');
  };
  // 메뉴가 닫히며 초점을 되돌릴 때 상세 칸의 이름 칸으로 보낸다
  const naming = useRef(false);
  const editPoint = () => {
    naming.current = true;
    openDrawer(true);
  };
  const nameField = () => {
    const field = naming.current ? frame.current?.querySelector<HTMLInputElement>('[data-field=name]') : null;
    naming.current = false;
    return field;
  };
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
  }, [map === null, asSheet]);
  const [search, setSearch] = useState('');
  const box = useRef<HTMLInputElement>(null);
  /** 고치다가 검색에서 벗어나도 고른 행은 그대로 둔다 */
  const [kept, setKept] = useState<number | null>(null);
  const addressOf = (point: Point) => (modbus ? formatAddress(point.area, point.address, map!.notation) : (point.at ?? ''));
  const found = useMemo(() => (map ? findPoints(map.points, search, addressOf) : null), [map, search]);
  const rows = useMemo(() => found && [...new Set(kept !== null && kept < map!.points.length ? [...found, kept] : found)].sort((a, b) => a - b), [found, kept, map]);
  // 시트는 주소 순서로 다닌다
  const stops = useMemo(() => (found && asSheet ? found.toSorted((a, b) => SHEETS.indexOf(map!.points[a]!.area) - SHEETS.indexOf(map!.points[b]!.area) || map!.points[a]!.address - map!.points[b]!.address) : found), [found, asSheet, map]);
  const clearSearch = () => {
    setSearch('');
    setKept(null);
  };
  /** 가상 스크롤이라 화면 밖의 행은 DOM 에 없다. 표의 높이가 바뀐 뒤에 움직인다 */
  const [going, reveal] = useState<number | null>(null);
  useEffect(() => {
    const element = grid.current;
    if (going === null) return;
    reveal(null);
    const top = (rows ? rows.indexOf(going) : going) * ROW;
    if (element && (top < element.scrollTop || top > element.scrollTop + element.clientHeight - ROW * 3)) element.scrollTop = Math.max(0, top - element.clientHeight / 2);
  }, [going]);
  const visit = (index: number | undefined) => {
    if (index === undefined) return;
    setVacant(false);
    setRow(index);
    setKept(null);
    reveal(index);
  };
  const lookFor = (text: string) => {
    setSearch(text);
    setKept(null);
    const next = map && findPoints(map.points, text, addressOf);
    // 숨은 항목이 골라져 있지 않게 첫 결과를 고른다
    if (next && !next.includes(row)) visit(next[0]);
    else if (next) reveal(row);
  };
  const step = (by: number) => {
    if (!stops?.length) return;
    const at = stops.indexOf(row);
    visit(stops[at < 0 ? 0 : (at + by + stops.length) % stops.length]);
  };
  useEffect(() => {
    const open = (event: KeyboardEvent) => {
      if (!(event.metaKey || event.ctrlKey) || document.querySelector('[role=dialog]')) return;
      // 표 안에서 누른 것은 적던 칸을 먼저 반영하는 onKeyDown 이 맡는다
      if (event.code === 'KeyS' && !frame.current?.contains(event.target as Node)) {
        event.preventDefault();
        document.getElementById('save-map')?.click();
      }
      if (event.code !== 'KeyF') return;
      event.preventDefault();
      box.current?.focus();
      box.current?.select();
    };
    window.addEventListener('keydown', open);
    return () => window.removeEventListener('keydown', open);
  }, []);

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

  const [all, setAll] = useState(false);
  const fix = useRef<string[] | null>(null);
  /** 문제가 있는 항목을 상세 칸에 열고 고칠 칸에 초점을 둔다. 항목이 아닌 맵의 문제는 맵 설정에서 고친다 */
  const repair = (issue: Issue, at = issue.rows[0]) => {
    if (at === undefined) return props.onMapSettings();
    if (rows && !rows.includes(at)) clearSearch();
    visit(at);
    openDrawer(true);
    fix.current = FIXES[issue.code] ?? [];
  };
  useEffect(() => {
    if (!fix.current) return;
    const fields = fix.current.map((name) => frame.current?.querySelector<HTMLInputElement | HTMLSelectElement>(`[data-fix="${name}"] :is(input, select):enabled`));
    fix.current = null;
    const field = fields.find(Boolean);
    field?.focus();
    if (field instanceof HTMLInputElement) field.select();
  });
  const { fixing, onFixing } = props;
  useEffect(() => {
    // 편집 중인 맵은 검사가 끝나야 문제를 안다
    if (!fixing || (draft && checked?.map !== draft.map)) return;
    onFixing();
    if (issues[0]) repair(issues[0]);
  }, [fixing, draft, checked, issues]);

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
  const select = useCallback((index: number) => {
    setRow(index);
    setKept(index);
  }, []);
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
    const cell = frame.current?.querySelector<HTMLInputElement>('[data-rejected]');
    if (cell) cell.focus();
    else props.onSave(false);
  };

  useEffect(() => {
    if (focusRow.current === null) return;
    const cell = focusRow.current.column === 'last' ? cellsOf(grid.current?.querySelector(`[data-row="${focusRow.current.row}"]`)).at(-1) : grid.current?.querySelector<HTMLInputElement>(`[data-row="${focusRow.current.row}"] [data-column="${focusRow.current.column}"]`);
    if (!cell) return;
    cell.focus();
    if (cell instanceof HTMLInputElement) cell.select();
    focusRow.current = null;
  });

  const add = () => {
    if (!map) return;
    const at = map.points.length ? Math.min(row, map.points.length - 1) + 1 : 0;
    clearSearch();
    update((map) => ({ ...map, points: map.points.toSpliced(at, 0, nextPoint(map.points, map.points[at - 1], modbus, family[0]?.examples[0])) }));
    setRow(at);
    focusRow.current = { row: at, column: modbus ? 'name' : 'address' };
    reveal(at);
  };
  const remove = () => {
    // 시트의 커서는 빈칸이 된 자리에 남는다
    if (asSheet) setVacant(true);
    update((map) => ({ ...map, points: map.points.toSpliced(row, 1) }));
    if (!found) return setRow(Math.max(0, row - 1));
    // 남은 결과 가운데 가까운 것을 고른다
    const left = found.filter((index) => index !== row);
    const next = left.findLast((index) => index < row) ?? left[0];
    setKept(null);
    if (next !== undefined) setRow(next > row ? next - 1 : next);
  };
  /** 보이는 행에서 위아래로 한 칸 */
  const beside = (by: number) => (rows ? rows[rows.indexOf(row) + by] : row + by);

  const onKeyDown = (event: React.KeyboardEvent) => {
    // 검색 칸의 되돌리기와 방향키는 글자를 고치는 데 쓴다
    // 창에서 누른 키도 React 에서는 여기까지 올라온다
    if (!editable || !event.currentTarget.contains(event.target as Node) || composing(event) || (event.target === box.current && event.code !== 'KeyS')) return;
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
    } else if (event.key === 'Tab' && !command && input.closest('[data-row]') && input === cellsOf(input.closest('[data-row]')).at(event.shiftKey ? 0 : -1)) {
      // 다음 행이 아직 그려지지 않았어도 표 밖으로 나가지 않게 한다
      const target = beside(event.shiftKey ? -1 : 1);
      if (target === undefined || target < 0 || target >= map!.points.length) return;
      event.preventDefault();
      focusRow.current = { row: target, column: event.shiftKey ? 'last' : 'address' };
      setRow(target);
      reveal(target);
    } else if (['ArrowDown', 'ArrowUp', 'Enter'].includes(event.key) && input.dataset.column && input instanceof HTMLInputElement) {
      const target = beside(event.key === 'ArrowUp' ? -1 : 1);
      if (target === undefined || target < 0 || target >= map!.points.length) return;
      event.preventDefault();
      // 화면 밖의 행은 아직 없으므로 고른 뒤 다시 그려질 때 초점을 옮긴다
      focusRow.current = { row: target, column: input.dataset.column };
      setRow(target);
      reveal(target);
    }
  };

  /** 항목을 고른 행 아래에 하나씩 더 넣는다. 주소는 원래 주소 뒤의 빈자리로 한다 */
  const insert = (items: Point[]) => {
    if (!map) return;
    const next = modbus ? duplicatePoints(map.points, items) : [...map.points, ...items.map((point) => ({ ...point, at: '', name: uniqueName(map.points, point.name) }))];
    const made = next.filter((point) => !map.points.includes(point));
    if (!made.length) return;
    clearSearch();
    const at = Math.min(row + 1, map.points.length);
    update((map) => ({ ...map, points: map.points.toSpliced(at, 0, ...made) }));
    setRow(at);
    reveal(at);
    say(t('{0}개 항목을 붙여넣었습니다', 'Pasted {0} points', [made.length]));
  };
  const copied = (point: Point): Clip => ({
    text: [modbus ? formatAddress(point.area, point.address, map!.notation) : (point.at ?? ''), point.name, point.type, point.scale ?? 1, point.unit ?? ''].join('\t'),
    items: [{ point, value: null }],
  });
  const pasteRows = (text: string) => {
    if (!editable || !map) return;
    const clip = recall(text);
    if (clip && clip.items.every(({ point }) => (point.at === undefined) === modbus)) return insert(clip.items.map(({ point }) => point));
    const { points, skipped } = parsePaste(text, map.notation, map.points, modbus);
    if (points.length) {
      clearSearch();
      update((map) => ({ ...map, points: [...map.points, ...points] }));
    }
    (skipped ? setPasted : say)(
      t('{0}개 항목을 붙여넣었습니다', 'Pasted {0} points', [points.length]) +
        (skipped ? t('. {0}줄은 읽지 못했습니다 (주소, 이름, 타입, 배율, 단위 순서)', '. {0} rows were not readable (address, name, type, scale, unit)', [skipped]) : ''),
    );
  };

  const onPaste = (event: React.ClipboardEvent) => {
    const text = event.clipboardData.getData('text');
    if (!event.currentTarget.contains(event.target as Node) || event.target === box.current || !editable || !map || (!/\t|\n./.test(text) && (event.target instanceof HTMLInputElement || !recall(text)))) return;
    event.preventDefault();
    pasteRows(text);
  };

  const badRows = useMemo(() => {
    const rows = new Map<number, string>();
    for (const issue of issues) for (const index of issue.rows) rows.set(index, [rows.get(index), issueText(issue, language)].filter(Boolean).join('\n'));
    return rows;
  }, [issues, language]);

  const settings = useMemo(() => ({ notation: map?.notation ?? 'zero', order: map?.order ?? 'ABCD', order16: map?.order16 }), [map?.notation, map?.order, map?.order16]);

  if (!map) return <Empty title={t('이 맵을 만들 수 없습니다', 'This map cannot be built')}>{details.error && explain(details.error, language)}</Empty>;

  const doc = details.map;
  const point = (asSheet && vacant) || (!asSheet && rows && !rows.includes(row)) ? undefined : map.points[row];
  const dirty = draft && isDirty(draft);
  const first = Math.max(0, Math.floor(view.top / ROW) - OVERSCAN);
  const count = rows ? rows.length : map.points.length;
  const last = Math.min(count, Math.ceil((view.top + view.height) / ROW) + OVERSCAN);
  const shown = Array.from({ length: Math.max(0, last - first) }, (_, at) => first + at);
  // 고른 행은 화면 밖에 있어도 남겨 둔다. 없애면 입력하던 내용이 사라진다
  const place = rows ? rows.indexOf(row) : row < count ? row : -1;
  if (place >= 0 && (place < first || place >= last)) shown.push(place);

  return (
    <div className="@container flex h-full flex-col outline-none" tabIndex={-1} ref={frame} onKeyDown={onKeyDown} onPaste={onPaste}>
      <div className="flex shrink-0 flex-wrap items-center gap-1.5 pb-3">
        {modbus && (
          <div className="flex h-8 items-center rounded-lg border border-input bg-foreground/4 p-0.5 dark:bg-black/30" role="group" aria-label={t('보기', 'View')}>
            {([[false, ListIcon, t('목록', 'List')], [true, Grid3x3Icon, t('시트', 'Sheet')]] as const).map(([value, Icon, label]) => (
              <button key={label} aria-pressed={sheet === value} className={cn('flex h-full items-center gap-1.5 rounded-md px-2.5 text-xs font-medium outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring', sheet === value ? 'bg-background text-foreground shadow-raise dark:bg-foreground/10' : 'text-muted-foreground')} onClick={() => show(value)}>
                <Icon className="size-3.5" aria-hidden />
                {label}
              </button>
            ))}
          </div>
        )}
        <div className="relative flex w-48 shrink-0 items-center @min-[880px]:w-60" role="search">
          <Input
            ref={box}
            type="search"
            className={cn('h-8 w-full text-ellipsis', search && 'pe-[104px]')}
            placeholder={t('항목이나 주소 찾기', 'Find a point or address')}
            aria-label={t('항목이나 주소 찾기', 'Find a point or address')}
            title={shortcut('F')}
            value={search}
            onChange={(event) => lookFor(event.target.value)}
            onKeyDown={(event) => {
              if (composing(event)) return;
              if (event.key === 'Enter' || event.key === 'ArrowDown' || event.key === 'ArrowUp') {
                event.preventDefault();
                step(event.key === 'ArrowUp' || event.shiftKey ? -1 : 1);
              } else if (event.key === 'Escape') {
                event.preventDefault();
                clearSearch();
              }
            }}
          />
          {search.trim() && found && (
            <span className="absolute end-1 flex items-center">
              <span role="status" className={cn('digits pe-1 text-xs', found.length ? 'text-muted-foreground' : 'text-destructive')} aria-label={found.length ? undefined : t('맞는 항목이 없습니다', 'No matching point')}>
                {found.length ? `${stops!.indexOf(row) + 1}/${found.length}` : '0'}
              </span>
              <Button size="icon-xs" variant="ghost" disabled={!found.length} aria-label={t('이전 결과', 'Previous result')} title={t('이전 결과', 'Previous result')} onClick={() => step(-1)}>
                <ChevronUpIcon />
              </Button>
              <Button size="icon-xs" variant="ghost" disabled={!found.length} aria-label={t('다음 결과', 'Next result')} title={t('다음 결과', 'Next result')} onClick={() => step(1)}>
                <ChevronDownIcon />
              </Button>
            </span>
          )}
        </div>
        {running.length > 1 && live && (
          <label className="mx-1 flex items-center gap-2 text-xs text-muted-foreground">
            {t('현재값을 볼 서버', 'Live values from')}
            <Select className="w-40 text-foreground [&_select]:h-8" value={live.config.id} onChange={setSource} options={running.map(({ config }) => ({ value: config.id, label: config.name }))} />
          </label>
        )}
        <div className="ms-auto flex items-center gap-1.5">
          {editable ? (
            <>
              {!asSheet && <Button variant="ghost" size="icon-sm" aria-label={t('항목 추가', 'Add point')} title={t('항목 추가', 'Add point')} onClick={add}>
                <PlusIcon />
              </Button>}
              <Button variant="ghost" size="icon-sm" disabled={!point} aria-label={t('항목 삭제', 'Delete point')} title={t('항목 삭제', 'Delete point')} onClick={remove}>
                <Trash2Icon />
              </Button>
              {!asSheet && <Button variant="ghost" size="icon-sm" disabled={map.points.length < 2} aria-label={t('주소순 정렬', 'Sort by address')} title={t('주소순 정렬', 'Sort by address')} onClick={() => update((map) => ({ ...map, points: sortPoints(map.points) }))}>
                <ArrowDownNarrowWideIcon />
              </Button>}
              <span className="mx-1 h-4 w-px bg-border" aria-hidden />
              <Button variant="ghost" size="icon-sm" disabled={!draft.past.length} aria-label={t('되돌리기', 'Undo')} title={t('되돌리기', 'Undo')} onClick={() => onDraft(undo)}>
                <Undo2Icon />
              </Button>
              <Button variant="ghost" size="icon-sm" disabled={!draft.future.length} aria-label={t('다시 실행', 'Redo')} title={t('다시 실행', 'Redo')} onClick={() => onDraft(redo)}>
                <Redo2Icon />
              </Button>
              <Button size="sm" id="save-map" variant={dirty ? 'default' : 'outline'} disabled={!dirty || props.stale} aria-label={t('저장', 'Save')} title={t('저장', 'Save')} onClick={save}>
                <SaveIcon />
                <span className="hidden @min-[720px]:inline">{t('저장', 'Save')}</span>
              </Button>
            </>
          ) : (
            <Button size="sm" variant="outline" onClick={props.onDetach}>
              {t('독립 맵으로 바꾸기', 'Turn into its own map')}
            </Button>
          )}
          <Button variant="ghost" size="icon-sm" className={cn(drawer && 'chosen text-primary')} aria-pressed={drawer} aria-label={t('상세 보기', 'Details')} title={drawer ? t('상세 닫기', 'Hide details') : t('상세 열기', 'Show details')} onClick={() => openDrawer(!drawer)}>
            <PanelRightIcon />
          </Button>
        </div>
      </div>

      <div className="flex flex-col gap-2 pb-3 empty:hidden">
        {pasted && (
          <Note action={<Button size="sm" variant="ghost" onClick={() => setPasted(null)}>{t('닫기', 'Dismiss')}</Button>}>{pasted}</Note>
        )}
        {isVariant(doc) && (
          <Note tone="info">
            {t('{0} 에 다음 변경을 적용한 복제본입니다. 기준 맵을 고치면 함께 바뀝니다: ', 'A variant of {0}. It follows changes to the base map: ', [doc.base])}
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
            {t('고치기 전에는 서버를 실행할 수 없습니다. ', 'Devices cannot run until this is fixed. ')}
            <ul className="mt-1 flex max-h-32 flex-col gap-0.5 overflow-y-auto">
              {(all ? issues : issues.slice(0, 3)).map((issue, index) => (
                <li key={index}>
                  {issue.rows.length > 1 ? (
                    <>
                      {issueName(issue, language)}:{' '}
                      {issue.rows.map((at, order) => (
                        <Fragment key={at}>
                          {order > 0 && ' · '}
                          <button className={LINK} onClick={() => repair(issue, at)}>
                            {map.points[at]?.name}
                          </button>
                        </Fragment>
                      ))}
                    </>
                  ) : (
                    <button className={LINK} onClick={() => repair(issue)}>
                      {map.points[issue.rows[0] ?? -1]?.name} {issue.code === 'nameDuplicate' ? issueName(issue, language) : issueText(issue, language)}
                    </button>
                  )}
                </li>
              ))}
            </ul>
            {issues.length > 3 && !all && (
              <button className={LINK} onClick={() => setAll(true)}>
                {t('외 {0}개', 'and {0} more', [issues.length - 3])}
              </button>
            )}
          </Note>
        )}
      </div>

      <div
        className={cn('grid min-h-0 flex-1 grid-rows-[minmax(0,1fr)] gap-3', drawer && 'grid-cols-[minmax(0,1fr)_280px] @min-[900px]:grid-cols-[minmax(0,1fr)_312px]')}
        onKeyDown={(event) => {
          // 칸에 적고 있거나 위에 뜬 창에서 누른 Esc 는 그쪽의 것이다
          if (event.key === 'Escape' && drawer && event.currentTarget.contains(event.target as Node) && !(event.target instanceof HTMLInputElement)) openDrawer(false);
        }}
      >
      {asSheet ? (
        <Sheet map={map} found={found} saved={draft?.saved} selected={vacant ? null : row} editable={editable} live={live} views={views} onDuplicate={props.onDuplicate} onEdit={editPoint} detailed={drawer} focusAfterMenu={nameField} onSelect={(index) => { setVacant(index === null); if (index !== null) setRow(index); }} onChange={update} say={say} fail={props.fail} />
      ) : (
      <div className="panel flex min-h-0 min-w-0 flex-1 flex-col">
      <RightClick
        ref={grid}
        finalFocus={() => nameField() ?? frame.current}
        entries={[
          { label: editable ? t('항목 수정', 'Edit point') : t('상세 보기', 'Details'), icon: <SlidersHorizontalIcon />, disabled: !point, run: editPoint },
          null,
          { label: t('복사', 'Copy'), icon: <CopyIcon />, disabled: !point, run: () => void copyText(copied(point!)) },
          { label: t('붙여넣기', 'Paste'), icon: <ClipboardPasteIcon />, keys: shortcut('V'), disabled: !editable, run: () => void pasteText().then((text) => (text === null ? props.fail(t('클립보드를 읽을 수 없습니다. {0} 로 붙여넣으세요', 'The clipboard cannot be read here. Press {0} to paste', [shortcut('V')])) : pasteRows(text))) },
          { label: t('항목 복제', 'Duplicate point'), icon: <CopyPlusIcon />, disabled: !editable || !point, run: () => insert([point!]) },
          { label: t('항목 삭제', 'Delete point'), icon: <Trash2Icon />, danger: true, disabled: !editable || !point, run: remove },
          null,
          { label: t('맵 전체 복제하기', 'Duplicate the whole map'), icon: <CopyPlusIcon />, run: props.onDuplicate },
        ]}
        className="@container min-h-0 flex-1 overflow-auto"
        role="table"
        aria-label={t('항목', 'Points')}
      >
        {map.points.length === 0 && editable && (
          <p className="px-4 py-4 text-[13px] leading-5 text-muted-foreground">
            {t('항목을 추가하거나, 스프레드시트에서 주소·이름·타입·배율·단위 열을 복사해 여기에 붙여넣으세요.', 'Add a point, or copy the columns address, name, type, scale and unit from a spreadsheet and paste them here.')}
          </p>
        )}
        {found && !count && <p className="px-4 py-4 text-[13px] leading-5 text-muted-foreground">{t('맞는 항목이 없습니다', 'No matching point')}</p>}
        <div role="row" className={cn('caption sticky top-0 z-10 grid h-9 items-center border-b bg-card px-[7px] font-medium', COLUMNS[layout], drawer ? LEAN[layout] : 'min-w-[692px]')}>
          {[t('주소', 'Address'), ...(modbus ? [t('영역', 'Area')] : []), t('이름', 'Name'), live ? t('현재값', 'Live value') : t('값 생성', 'Generated'), t('타입', 'Type'), ...(memory ? [t('순서', 'Order')] : []), t('배율', 'Scale'), t('단위', 'Unit')].map((label, index) => (
            <span key={index} role="columnheader" title={label} className={cn('truncate px-[9px]', index === (modbus ? 3 : 2) && 'pe-5 text-end')}>
              {label}
            </span>
          ))}
        </div>
        <div className={cn('relative', !drawer && 'min-w-[692px]')} style={{ height: count * ROW }}>
          {shown.map((at) => [at, rows ? rows[at]! : at] as const).map(([at, index]) => (
            <Row
              // 밖에서 저장한 맵으로 바뀌면 적다 만 것이 다른 항목에 들어가지 않게 새로 그린다
              key={`${draft?.opened}:${index}`}
              index={index}
              at={at}
              point={map.points[index]!}
              map={settings}
              layout={layout}
              lean={drawer}
              selected={index === row}
              editable={editable}
              problem={badRows.get(index)}
              text={live ? (views[map.points[index]!.name]?.text ?? (views === NONE ? '' : undefined)) : undefined}
              onSelect={select}
              onChange={setPoint}
              onReject={reject}
            />
          ))}
        </div>
      </RightClick>
      {!modbus && family[0] && (
        <details className="shrink-0 border-t px-4 py-2.5 text-xs text-muted-foreground">
          <summary className="cursor-pointer">
            {t('주소 예', 'Addresses')} <span className="ms-1 font-mono text-foreground">{family[0].examples.join('  ')}</span>
          </summary>
          <p className="mt-1.5 text-foreground select-text">{addressHelp(family[0], language)}</p>
        </details>
      )}
      </div>
      )}
      {drawer && (
        <aside className="panel flex min-h-0 min-w-0 flex-col" aria-label={editable ? t('항목 수정', 'Edit point') : t('상세', 'Details')}>
          <div className={cn('flex shrink-0 items-center border-b bg-card ps-4 pe-1', /* 옆 표의 머리와 높이를 맞춘다 */ asSheet ? 'h-11' : 'h-9')}>
            <h3 className="min-w-0 flex-1 truncate text-[13px] font-semibold" >{editable ? t('항목 수정', 'Edit point') : t('상세', 'Details')}</h3>
            <Button variant="ghost" size="icon-sm" aria-label={t('상세 닫기', 'Hide details')} title={`${t('상세 닫기', 'Hide details')}  Esc`} onClick={() => openDrawer(false)}>
              <XIcon />
            </Button>
          </div>
          <div className="min-h-0 flex-1 overflow-x-hidden overflow-y-auto px-4 pt-4 pb-5">
            {point ? (
              <Inspector key={`${draft?.opened}:${row}:${map.points.length}`} point={point} map={settings} problem={badRows.has(row)} editable={editable} memory={memory} view={live ? views[point.name] : undefined} device={live} onChange={(fields) => setPoint(row, fields)} onReject={reject} fail={props.fail} />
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

const LINK = 'rounded-sm text-start font-medium underline underline-offset-2 outline-none hover:decoration-2 focus-visible:ring-2 focus-visible:ring-ring';

const Row = memo(function Row({
  index,
  at,
  point,
  map,
  layout,
  lean,
  selected,
  editable,
  problem,
  text,
  onSelect,
  onChange,
  onReject,
}: {
  index: number;
  /** 보이는 행 가운데 몇 번째인가 */
  at: number;
  point: Point;
  map: Pick<BaseMap, 'notation' | 'order' | 'order16'>;
  layout: Layout;
  lean: boolean;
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
      onContextMenu={() => onSelect(index)}
      style={{ top: at * ROW, height: ROW }}
      className={cn('absolute inset-x-0 grid items-center border-b border-border/70 px-[7px]', COLUMNS[layout], lean && LEAN[layout], problem && 'bg-destructive/8', selected ? 'picked' : 'hover:bg-muted/60')}
    >
      <CommitInput
        data-column="address"
        aria-label={t('주소', 'Address')}
        aria-invalid={!!problem}
        className="digits text-muted-foreground"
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
      <CommitInput data-column="name" aria-label={t('이름', 'Name')} className="font-medium" disabled={!editable} value={point.name} onCommit={(name) => set({ name: name.trim() })} />
      {text === undefined ? (
        <span className="truncate ps-2 pe-5 text-end text-xs text-muted-foreground">{sourceText(point.source, t)}</span>
      ) : (
        <span className="truncate ps-2 pe-5 text-end text-[13px]"><span className="digits">{text}</span></span>
      )}
      <Pick mono label={t('타입', 'Type')} disabled={!editable || isBitArea(point)} value={point.type} options={TYPES.map((type) => [type, type])} onChange={(type) => set({ type: type as Point['type'] })} />
      {layout === 'tag' ? null : hasOrder ? (
        <Pick
          mono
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
          className="digits"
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
    </div>
  );
});

function Pick({ label, value, options, onChange, disabled, muted, mono }: { label: string; value: string; options: [string, string][]; onChange: (value: string) => void; disabled?: boolean; muted?: boolean; mono?: boolean }) {
  return (
    <select aria-label={label} className={cn('cell appearance-none truncate', mono && 'digits text-[12.5px]', muted ? 'text-muted-foreground' : 'text-foreground/80')} disabled={disabled} value={value} onChange={(event) => onChange(event.target.value)}>
      {options.map(([value, text]) => (
        <option key={value} value={value} className="bg-[Canvas] text-[CanvasText]">
          {text}
        </option>
      ))}
    </select>
  );
}


export function notationName(notation: Notation, t: Translate): string {
  return { modicon: t('40001 형식', '40001 style'), zero: t('0부터 시작', 'From 0'), one: t('1부터 시작', 'From 1'), hex: t('16진수 (0부터)', 'Hex (from 0)') }[notation];
}

function opText(op: { op: string; [field: string]: unknown }): string {
  const names = Array.isArray(op.points) && op.points.length ? ` (${op.points.join(', ')})` : '';
  const main = { shift: `${Number(op.by) > 0 ? '+' : ''}${op.by}`, scale: `×${op.times}`, remove: '−' }[op.op] ?? `${op.from ? `${op.from}→` : ''}${op.to}`;
  return `${op.op} ${main}${names}`;
}
