'use client';

import { cn } from 'cn';
import { ClipboardPasteIcon, CopyIcon, CopyPlusIcon, LockIcon, PencilIcon, PlusIcon, SlidersHorizontalIcon, Trash2Icon } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { flushSync } from 'react-dom';
import { Select } from '@/components/common';
import { SHEETS } from '@/components/Editor';
import { areaName, sourceText } from '@/components/Inspector';
import { Button } from '@/components/ui/button';
import { RightClick } from '@/components/ui/context-menu';
import { formatAddress, parseAddress } from '@/lib/address';
import { type Clip, copyText, pasteText, recall, remember, shortcut } from '@/lib/clip';
import { countOf } from '@/lib/connect';
import { call } from '@/lib/api';
import { isMultiWord, tidyPoint, uniqueName } from '@/lib/edit';
import { composing } from '@/lib/keys';
import { usePreferences } from '@/lib/preferences';
import { applied, blocker, countIn, duplicatePoints, fillWith, fitting, jump, pasteAt, pointFor, retype, slotsOf, SPACE, spread, throughEnd, typeFor, typeForWidth, withValue } from '@/lib/sheet';
import { type Area, type BaseMap, type DataType, type Device, ORDERS, ORDERS16, type Order, type Point, type PointView, TYPES } from '@/lib/types';

const FORMATS = ['value', 'dec', 'hex', 'bin'] as const;
/** 여러 칸을 고르면 바로 채울 수 있게 보이는 타입 */
const FILLS: DataType[] = ['uint16', 'int16', 'uint32', 'int32', 'float32', 'uint64', 'int64', 'float64'];
const ROW = 46;
/** 주소 열의 너비 */
const HEAD = 68;
const OVERSCAN = 4;

/** 메모리를 스프레드시트처럼 주소 순서대로 보고 고친다. 서버가 켜져 있으면 기기의 값을, 아니면 맵의 값을 바꾼다. */
export function Sheet({
  map,
  found,
  saved,
  selected,
  editable,
  live,
  views,
  onSelect,
  onChange,
  onDuplicate,
  onEdit,
  detailed,
  focusAfterMenu,
  say,
  fail,
}: {
  map: BaseMap;
  /** 검색에 맞는 항목. 검색하지 않으면 null */
  found: number[] | null;
  /** 기기가 쓰고 있는 저장본. 고칠 수 없는 맵이면 없다 */
  saved: BaseMap | undefined;
  selected: number | null;
  editable: boolean;
  live: Device | undefined;
  views: Record<string, PointView>;
  /** 빈 칸이면 null */
  onSelect: (index: number | null) => void;
  onChange: (edit: (map: BaseMap) => BaseMap) => void;
  /** 맵 전체를 복제한다 */
  onDuplicate: () => void;
  /** 고른 항목을 상세 칸에서 고친다 */
  onEdit: () => void;
  /** 상세 칸이 열려 있다. 항목의 타입과 순서는 거기에 있으므로 도구 줄에서 뺀다 */
  detailed: boolean;
  /** 메뉴를 닫고 초점을 받을 상세의 입력 칸 */
  focusAfterMenu: () => HTMLElement | null | undefined;
  say: (text: string) => void;
  fail: (error: unknown) => void;
}) {
  const { t } = usePreferences();
  const { points, notation } = map;
  const chosen = selected === null ? undefined : points[selected];
  const [area, setArea] = useState<Area>(chosen?.area ?? 'holding');
  const [cursor, setCursor] = useState(chosen?.address ?? 0);
  const [anchor, setAnchor] = useState(cursor);
  const [editing, setEditing] = useState<string | null>(null);
  const [format, setFormat] = useState<(typeof FORMATS)[number]>('value');
  /** 빈 칸에 만들 항목의 타입. 비어 있으면 값에 맞춘다 */
  const [wanted, setWanted] = useState<DataType | ''>('');
  const [target, setTarget] = useState<string | null>(null);
  const [view, setView] = useState({ top: 0, height: 600 });
  const grid = useRef<HTMLDivElement>(null);
  /** 입력 중인 칸의 처음 값. 포커스가 옮겨질 때 두 번 넣지 않도록 끝나면 null 이 된다 */
  const typing = useRef<{ from?: string; /** 고른 칸의 수 */ width: number } | null>(null);
  /** 모서리를 끌어 복사하는 항목 */
  const [filling, setFilling] = useState<Point | null>(null);
  /** 모서리를 잡았을 때의 칸 */
  const gripped = useRef(cursor);
  /** 끌어서 여러 칸을 골랐을 때 타입 단추를 보인다 */
  const [offer, setOffer] = useState(false);
  /** 오른쪽 클릭한 칸. 키보드로 메뉴를 열면 null 이고 커서가 있는 칸을 쓴다 */
  const [aim, setAim] = useState<number | null>(null);
  const columns = notation === 'hex' ? 16 : 10;
  const rows = Math.ceil(SPACE / columns);
  const slots = useMemo(() => slotsOf(points, area), [points, area]);
  const hits = useMemo(() => found && new Set(found), [found]);
  const bits = area === 'coil' || area === 'discrete';
  const raw = live && !bits ? format : 'value';

  // 상세 칸을 열어 시트가 좁아져도 고른 칸이 보이게 한다
  const sideways = useRef(() => {});
  useEffect(() => {
    const element = grid.current!;
    const measure = () => setView({ top: element.scrollTop, height: element.clientHeight });
    const observer = new ResizeObserver(() => {
      measure();
      sideways.current();
    });
    observer.observe(element);
    element.addEventListener('scroll', measure, { passive: true });
    element.focus();
    return () => {
      observer.disconnect();
      element.removeEventListener('scroll', measure);
    };
  }, []);

  const across = (address: number) => {
    const element = grid.current!;
    const cell = (element.scrollWidth - HEAD) / columns;
    const left = (address % columns) * cell;
    if (left < element.scrollLeft) element.scrollLeft = left;
    else if (left + cell > element.scrollLeft + element.clientWidth - HEAD) element.scrollLeft = left + cell - element.clientWidth + HEAD;
  };
  useEffect(() => {
    sideways.current = () => across(cursor);
  });
  const reveal = (address: number, center = false) => {
    const element = grid.current!;
    const top = Math.floor(address / columns) * ROW;
    const room = element.clientHeight - 32;
    if (center) element.scrollTop = Math.max(0, top - ROW);
    else if (top < element.scrollTop) element.scrollTop = top;
    else if (top + ROW > element.scrollTop + room) element.scrollTop = top + ROW - room;
    across(address);
  };
  const move = (address: number, extend = false, from = slots, center = false) => {
    const next = Math.max(0, Math.min(SPACE - 1, address));
    setEditing(null);
    setOffer(extend);
    setCursor(next);
    if (!extend) setAnchor(next);
    onSelect(from.get(next)?.[0]?.index ?? null);
    reveal(next, center);
  };
  const open = (next: Area, address?: number) => {
    const there = slotsOf(points, next);
    setArea(next);
    move(address ?? Math.min(...there.keys(), SPACE), false, there, true);
    if (address === undefined && !there.size) move(0, false, there, true);
  };
  // 문제 목록이나 실행 취소로 다른 항목이 골라지면 따라간다
  useEffect(() => {
    if (!chosen || (chosen.area === area && slots.get(cursor)?.some(({ index }) => index === selected))) return;
    open(chosen.area, chosen.address);
  }, [selected, chosen]);
  useEffect(() => reveal(cursor, true), [columns]);

  /** 켜진 기기에 있는 값. 저장하지 않은 모양의 항목은 기기에 아직 없다 */
  const viewOf = (point: Point) => (live && applied(map, saved, point) ? views[point.name] : undefined);
  const text = (point: Point) => {
    const now = viewOf(point);
    if (now) return now.value === null ? '' : typeof now.value === 'boolean' ? (now.value ? '1' : '0') : now.text;
    if (point.source?.kind === 'fixed') return typeof point.source.value === 'boolean' ? (point.source.value ? '1' : '0') : String(point.source.value ?? '');
    return point.source ? sourceText(point.source, t) : bits || point.type !== 'string' ? '0' : '';
  };
  const word = (value: number) => (raw === 'hex' ? value.toString(16).toUpperCase().padStart(4, '0') : raw === 'bin' ? value.toString(2).padStart(16, '0').replace(/(.{8})/, '$1 ') : String(value));

  const crowded = (name: string, type: DataType, other: string) => t('{0} 을(를) {1} 로 바꿀 수 없습니다. 다음 주소를 {2} 이(가) 쓰고 있습니다. 두 칸을 함께 선택하거나 {2} 을(를) 먼저 옮기세요', '{0} cannot become {1} because {2} uses the next address. Select both cells, or move {2} first', [name, type, other]);
  /** 주소별 값을 한 번에 넣는다. 맵에 적을 값은 하나라도 틀리면 아무것도 넣지 않는다. */
  const put = async (values: [number, string][], kind: DataType | undefined = wanted || undefined): Promise<{ done: number; failed: boolean }> => {
    const drafts: [number, string][] = [];
    const writes: [string, string][] = [];
    for (const [address, value] of values) {
      const point = points[slots.get(address)?.[0]?.index ?? -1];
      // 지금 타입에 담을 수 없는 값은 맵에서 타입부터 키워야 한다
      if (!live || !point || !viewOf(point) || (editable && typeFor(point, value) !== point.type)) drafts.push([address, value]);
      // 여러 레지스터를 쓰는 항목은 첫 칸에서만 바꾼다
      else if (!slots.get(address)![0]!.offset || values.length === 1) writes.push([point.name, value]);
    }
    // 기기에 하나씩 쓰는 동안 고친 것을 덮지 않게 맵부터 고친다
    let done = drafts.length && editable ? draw(drafts, values.length > 1, kind) : 0;
    if (done === null) return { done: 0, failed: true };
    for (const [point, value] of writes) {
      try {
        await call(value.trim() ? 'write_point' : 'release_point', { device: live!.config.id, point, value });
        done++;
      } catch (error) {
        fail(error);
        return { done, failed: true };
      }
    }
    if (drafts.length && !editable) fail(t('바꾼 복제본은 기준 맵에서 고칩니다. 서버를 실행하면 값을 바꿔 볼 수 있습니다', 'A variant is changed in its base map. Start the server to try other values'));
    return { done, failed: drafts.length > 0 && !editable };
  };
  /** 맵에 값을 적고 적은 수를 돌려준다. 넣을 수 없는 값이 있으면 까닭을 알리고 null 이다. */
  const draw = (drafts: [number, string][], many: boolean, kind: DataType | undefined): number | null => {
    let done = 0;
    const refuse = (reason: string) => {
      fail(reason);
      return null;
    };
    let next = points;
    let note = '';
    // 앞에 넣은 값이 여러 칸을 차지하면 같은 줄의 뒤 값을 그만큼 민다
    const placed = new Set<string>();
    let shift = 0;
    let line = -1;
    for (const [wish, value] of drafts) {
      if (Math.floor(wish / columns) !== line) shift = 0;
      line = Math.floor(wish / columns);
      let address = wish + shift;
      let slot = slotsOf(next, area).get(address)?.[0];
      if (slot?.offset && placed.has(next[slot.index]!.name)) {
        shift += slot.count - slot.offset;
        address = wish + shift;
        slot = slotsOf(next, area).get(address)?.[0];
      }
      if (address >= SPACE) continue;
      if (slot) {
        if (slot.offset && many) continue;
        const point = next[slot.index]!;
        const type = typeFor(point, value);
        const other = type === point.type ? undefined : blocker(next, point, type);
        if (other) {
          return refuse(crowded(point.name, type, other.name));
        }
        const changed = withValue({ ...point, type }, value);
        if (!changed) {
          return refuse(`${point.name}: "${value}" is not a number`);
        }
        if (type !== point.type) note = point.bits?.length ? t('{0} 의 타입을 {1} 로 바꿨습니다. 비트 이름은 빠집니다', 'Changed {0} to {1}. Its bit names are removed', [point.name, type]) : t('{0} 의 타입을 {1} 로 바꿨습니다', 'Changed {0} to {1}', [point.name, type]);
        const { index: at } = slot;
        next = next.map((point, index) => (index === at ? tidyPoint(changed) : point));
        placed.add(point.name);
      } else {
        if (!value.trim()) continue;
        const made = pointFor(next, area, address, value, kind);
        if (!made) {
          return refuse(`${formatAddress(area, address, notation)}: "${value}" is not a number`);
        }
        const other = blocker(next, made, made.type);
        if (other) {
          return refuse(crowded(formatAddress(area, address, notation), made.type, other.name));
        }
        next = [...next, made];
        placed.add(made.name);
      }
      done++;
    }
    if (next !== points) onChange((map) => ({ ...map, points: next }));
    if (done && (note || live)) say([note, live && t('저장하면 서버에 반영됩니다', 'Save to apply it to the server')].filter(Boolean).join('. '));
    const at = slotsOf(next, area).get(cursor)?.[0]?.index;
    if (at !== undefined) onSelect(at);
    return done;
  };
  const commit = (value: string, step: number) => {
    if (!typing.current) return;
    const changed = typing.current.from !== value;
    const kind = typeForWidth(bits ? 1 : typing.current.width, value) ?? (wanted || undefined);
    typing.current = null;
    const slot = slots.get(cursor)?.[0];
    setEditing(null);
    if (step) grid.current?.focus();
    if (changed) void put([[cursor, value]], kind);
    // 여러 칸을 쓰는 항목은 건너뛴다
    const point = slot && points[slot.index]!;
    // 새로 만들거나 커지는 항목이 차지할 칸까지 건너뛴다
    const made = changed && !(point && slot.offset) ? (point ? editable && { ...point, type: typeFor(point, value) } : editable && value.trim() && pointFor(points, area, cursor, value, kind)) : null;
    const width = made ? countOf(tidyPoint(made)) : slot ? slot.count - slot.offset : 1;
    const next = step === 1 ? cursor + width : cursor + step;
    if (step && next >= 0 && next < SPACE) {
      setCursor(next);
      setAnchor(next);
      // 빈 칸이어도 알려야 방금 만든 항목으로 되돌아가지 않는다
      onSelect(slots.get(next)?.[0]?.index ?? null);
      reveal(next);
    }
  };
  const edit = (start?: string, only?: number) => {
    // 여러 칸을 골랐으면 첫 칸에 적고, 그 폭에 맞는 타입으로 넣는다
    const at = only ?? box.top * columns + box.left;
    const width = only === undefined && box.top === box.bottom ? box.right - box.left + 1 : 1;
    const point = points[slots.get(at)?.[0]?.index ?? -1];
    setFormat('value');
    setOffer(false);
    setCursor(at);
    setAnchor(at);
    onSelect(slots.get(at)?.[0]?.index ?? null);
    const from = point && (live || point.source?.kind === 'fixed' || !point.source) ? text(point) : '';
    typing.current = start === undefined ? { from, width } : { width };
    setEditing(start ?? from);
  };

  const box = {
    top: Math.min(Math.floor(anchor / columns), Math.floor(cursor / columns)),
    bottom: Math.max(Math.floor(anchor / columns), Math.floor(cursor / columns)),
    left: Math.min(anchor % columns, cursor % columns),
    right: Math.max(anchor % columns, cursor % columns),
  };
  const range = () => {
    const out: number[][] = [];
    for (let row = box.top; row <= box.bottom; row++) out.push(Array.from({ length: box.right - box.left + 1 }, (_, at) => row * columns + box.left + at).filter((address) => address < SPACE));
    return out;
  };

  const onKeyDown = (event: React.KeyboardEvent) => {
    if (editing !== null || event.target !== grid.current) return;
    const command = event.metaKey || event.ctrlKey;
    const slot = slots.get(cursor)?.[0];
    const column = cursor % columns;
    const steps: Record<string, () => number> = {
      ArrowLeft: () => (command ? jump(slots, cursor, -1, 0) : cursor - 1),
      ArrowRight: () => (command ? jump(slots, cursor, 1, cursor) : cursor + (slot && !event.shiftKey ? slot.count - slot.offset : 1)),
      ArrowUp: () => (command ? jump(slots, cursor, -columns, column) : cursor - columns),
      ArrowDown: () => (command ? jump(slots, cursor, columns, cursor) : cursor + columns),
      PageUp: () => cursor - columns * Math.max(1, Math.floor(view.height / ROW) - 1),
      PageDown: () => cursor + columns * Math.max(1, Math.floor(view.height / ROW) - 1),
      Home: () => (command ? 0 : cursor - column),
      End: () => (command ? Math.max(0, ...slots.keys()) : cursor - column + columns - 1),
    };
    if (steps[event.key]) {
      event.preventDefault();
      const next = steps[event.key]!();
      if (next >= 0 && next < SPACE) move(next, event.shiftKey);
    } else if (event.key === 'Enter' || event.key === 'F2') {
      event.preventDefault();
      edit();
    } else if (event.key === 'Delete' || event.key === 'Backspace') {
      event.preventDefault();
      void put(range().flat().filter((address) => slots.get(address)?.[0]?.offset === 0).map((address) => [address, '']));
    } else if (event.key === 'Escape') {
      setAnchor(cursor);
      setOffer(false);
    }
    else if (!command && !event.altKey && (composing(event) || (event.key.length === 1 && event.key > '\u024f'))) {
      // 한글처럼 조합하는 글자는 입력 칸이 처음부터 받아야 나뉘지 않는다
      flushSync(() => edit(''));
    } else if (event.key.length === 1 && event.key !== ' ' && !command && !event.altKey) {
      event.preventDefault();
      edit(event.key);
    }
  };
  /** 고른 칸에서 시작하는 항목 */
  const picked = () => range().flat().flatMap((address) => (slots.get(address) ?? []).filter(({ offset }) => !offset).map(({ index }) => points[index]!));
  const taken = (): Clip => {
    const lines = range().map((line) =>
      line
        .map((address) => {
          const slot = slots.get(address)?.[0];
          const point = slot && points[slot.index]!;
          if (!point) return '';
          if (raw !== 'value') return word(viewOf(point)?.raw[slot.offset] ?? 0);
          return slot.offset ? '' : text(point);
        })
        .join('\t'),
    );
    const fixed = (point: Point) => !!viewOf(point) || !point.source || point.source.kind === 'fixed';
    return { text: lines.join('\n'), items: picked().map((point) => ({ point: (viewOf(point)?.held && withValue(point, text(point))) || point, value: fixed(point) ? text(point) : null })) };
  };
  const paste = async (copied: string) => {
    const start = box.top * columns + box.left;
    const clip = recall(copied);
    const sameKind = clip?.items.every(({ point }) => (point.type === 'bool') === bits);
    if (!clip || !sameKind) {
      const { done, failed } = await put(spread(copied, start, columns));
      if (done && !failed) say(t('{0}개 값을 붙여넣었습니다', 'Pasted {0} values', [done]));
      return;
    }
    // 복사한 칸의 왼쪽 위가 비어 있어도 첫 항목부터 놓는다
    const origin = Math.min(...clip.items.map(({ point }) => point.address));
    const one = clip.items.length === 1 ? countOf(clip.items[0]!.point) : 0;
    // 하나를 복사하고 여러 칸을 골랐으면 고른 칸을 모두 채운다
    const starts = one ? runs().flatMap((run) => run.filter((_, at) => at % one === 0 && (at === 0 || at + one <= run.length))) : [start];
    const values: [number, string][] = [];
    const shapes: [number, Point[]][] = [];
    for (const start of starts) {
      const fresh = clip.items.filter(({ point, value }) => {
        const address = point.address - origin + start;
        const slot = slots.get(address);
        const there = slot?.length === 1 && !slot[0]!.offset ? points[slot[0]!.index]! : undefined;
        // 켜진 기기에 같은 모양의 항목이 있으면 값만 넣는다
        if (value === null || !there || !viewOf(there) || there.type !== point.type || (there.scale ?? 1) !== (point.scale ?? 1) || (there.offset ?? 0) !== (point.offset ?? 0)) return true;
        values.push([address, value]);
        return false;
      });
      if (fresh.length) shapes.push([start + Math.min(...fresh.map(({ point }) => point.address)) - origin, fresh.map(({ point }) => point)]);
    }
    const sent = values.length ? await put(values) : { done: 0, failed: false };
    if (sent.failed) return;
    let done = sent.done;
    let lost = 0;
    if (shapes.length) {
      if (!editable) return fail(t('바꾼 복제본은 기준 맵에서 고칩니다. 서버를 실행하면 값을 바꿔 볼 수 있습니다', 'A variant is changed in its base map. Start the server to try other values'));
      onChange((map) => ({ ...map, points: shapes.reduce((points, [start, items]) => pasteAt(points, items, area, start), map.points) }));
      const all = shapes.reduce((sum, [, items]) => sum + items.length, 0);
      const fit = shapes.reduce((sum, [start, items]) => sum + fitting(items, start).length, 0);
      done += fit;
      lost = all - fit;
    }
    if (done || lost) say([t('{0}개 항목을 붙여넣었습니다', 'Pasted {0} points', [done]), lost && t('마지막 주소를 넘는 {0}개는 넣지 않았습니다', '{0} past the last address were left out', [lost]), shapes.length && live && t('저장하면 서버에 반영됩니다', 'Save to apply it to the server')].filter(Boolean).join('. '));
  };
  const onCopy = (event: React.ClipboardEvent) => {
    if (editing !== null || event.target instanceof HTMLInputElement) return;
    event.preventDefault();
    const clip = taken();
    remember(clip);
    event.clipboardData.setData('text/plain', clip.text);
  };
  const onPaste = (event: React.ClipboardEvent) => {
    event.stopPropagation();
    if (editing !== null || event.target instanceof HTMLInputElement) return;
    event.preventDefault();
    void paste(event.clipboardData.getData('text'));
  };

  const here = (slots.get(cursor) ?? []).map(({ index }) => points[index]!);
  const held = here.find((point) => viewOf(point)?.held);
  const ordered = !bits && here.length === 1 && !/^(u?int8|bool)$/.test(here[0]!.type);
  const setHere = (fields: Partial<Point>) => {
    const index = slots.get(cursor)![0]!.index;
    onChange((map) => ({ ...map, points: map.points.map((point, at) => (at === index ? tidyPoint({ ...point, ...fields }) : point)) }));
  };
  /** 줄 전체를 골랐으면 다음 줄까지 이어진 것으로 본다 */
  const runs = () => {
    const lines = range();
    const all = lines[0]!.length === columns ? [lines.flat()] : lines;
    // 합쳐 보이는 칸은 첫 주소만 골라지므로 마지막 항목의 끝까지 넓힌다
    return anchor === cursor ? all : all.map((run) => throughEnd(slots, run));
  };
  useEffect(() => {
    if (!filling) return;
    const drop = () => {
      const moved = cursor !== gripped.current;
      const next = moved ? fillWith(points, area, runs(), filling) : points;
      setFilling(null);
      setOffer(false);
      if (next.length === points.length) return;
      onChange((map) => ({ ...map, points: next }));
      say([t('{0}개를 채웠습니다', 'Filled {0}', [next.length - points.length]), live && t('저장하면 서버에 반영됩니다', 'Save to apply it to the server')].filter(Boolean).join('. '));
    };
    window.addEventListener('pointerup', drop);
    return () => window.removeEventListener('pointerup', drop);
  });
  /** 고른 칸들을 이 타입으로 채운다. 네 칸을 고르고 uint32 를 고르면 두 개가 된다 */
  const changeType = (type: DataType) => {
    const result = retype(points, area, runs(), type);
    if (result.blocked) {
      const { address, by } = result.blocked;
      const name = points[slots.get(address)?.[0]?.index ?? -1]?.name ?? formatAddress(area, address, notation);
      return fail(crowded(name, type, by.name));
    }
    onChange((map) => ({ ...map, points: result.points }));
    // 이어서 첫 값부터 적을 수 있게 처음 칸으로 간다
    move(box.top * columns + box.left, false, slotsOf(result.points, area));
    grid.current?.focus();
    if (live) say(t('저장하면 서버에 반영됩니다', 'Save to apply it to the server'));
  };
  const chosenPoints = picked();
  const spot = aim ?? cursor;
  const aimed = slots.get(spot) ?? [];
  const entries = [
    { label: aimed.length ? t('값 수정', 'Edit value') : t('값 입력', 'Enter a value'), icon: <PencilIcon />, keys: 'Enter', disabled: !editable && !live, run: () => edit(undefined, spot) },
    ...(aimed.length
      ? aimed.map(({ index }) => ({
          label: [editable ? t('항목 수정', 'Edit point') : t('상세 보기', 'Details'), aimed.length > 1 && points[index]!.name].filter(Boolean).join(': '),
          icon: <SlidersHorizontalIcon />,
          run: () => {
            move(spot);
            onSelect(index);
            onEdit();
          },
        }))
      : [
          {
            label: t('항목 추가', 'Add point'),
            icon: <PlusIcon />,
            disabled: !editable,
            run: () => {
              const made = tidyPoint({ name: uniqueName(points, `p${spot}`), area, address: spot, type: 'uint16', access: area === 'holding' || area === 'coil' ? 'rw' : 'r' });
              const next = [...points, wanted && !blocker(points, made, wanted) ? tidyPoint({ ...made, type: wanted }) : made];
              onChange((map) => ({ ...map, points: next }));
              move(spot, false, slotsOf(next, area));
              onEdit();
              if (live) say(t('저장하면 서버에 반영됩니다', 'Save to apply it to the server'));
            },
          },
        ]),
    null,
    { label: t('복사', 'Copy'), icon: <CopyIcon />, keys: shortcut('C'), run: () => void copyText(taken()) },
    { label: t('붙여넣기', 'Paste'), icon: <ClipboardPasteIcon />, keys: shortcut('V'), run: () => void pasteText().then((text) => (text === null ? fail(t('클립보드를 읽을 수 없습니다. {0} 로 붙여넣으세요', 'The clipboard cannot be read here. Press {0} to paste', [shortcut('V')])) : paste(text))) },
    {
      label: t('항목 복제', 'Duplicate point'),
      icon: <CopyPlusIcon />,
      disabled: !editable || !chosenPoints.length,
      run: () => {
        const next = duplicatePoints(points, chosenPoints);
        onChange((map) => ({ ...map, points: next }));
        const made = next.find((point) => !points.includes(point));
        if (made) move(made.address, false, slotsOf(next, area));
        if (live) say(t('저장하면 서버에 반영됩니다', 'Save to apply it to the server'));
      },
    },
    { label: t('항목 삭제', 'Delete point'), icon: <Trash2Icon />, danger: true, disabled: !editable || !chosenPoints.length, run: () => { onSelect(null); onChange((map) => ({ ...map, points: map.points.filter((point) => !chosenPoints.includes(point)) })); } },
    null,
    { label: t('맵 전체 복제하기', 'Duplicate the whole map'), icon: <CopyPlusIcon />, run: onDuplicate },
  ];
  const first = Math.max(0, Math.floor(view.top / ROW) - OVERSCAN);
  const last = Math.min(rows, Math.ceil((view.top + view.height) / ROW) + OVERSCAN);
  const template = { gridTemplateColumns: `68px repeat(${columns}, minmax(${raw === 'bin' ? 128 : 84}px, 1fr))` };
  const width = 68 + columns * (raw === 'bin' ? 128 : 84);

  const renderRow = (row: number) => {
    const cells: React.ReactNode[] = [];
    for (let column = 0; column < columns; ) {
      const address = row * columns + column;
      if (address >= SPACE) break;
      const list = slots.get(address) ?? [];
      const slot = list[0];
      // 원시 값으로 볼 때는 레지스터마다 한 칸이고, 아니면 여러 레지스터를 쓰는 항목을 합쳐 보인다
      const span = slot && raw === 'value' && list.length === 1 ? Math.min(slot.count - slot.offset, columns - column) : 1;
      const active = cursor >= address && cursor < address + span;
      const inside = row >= box.top && row <= box.bottom && column + span > box.left && column <= box.right;
      const names = list.map(({ index }) => points[index]!.name);
      const shown = !slot ? '' : raw === 'value' ? list.map(({ index }) => text(points[index]!)).join(' / ') : word(viewOf(points[slot.index]!)?.raw[slot.offset] ?? 0);
      cells.push(
        <div
          key={address}
          id={`cell-${address}`}
          role="gridcell"
          aria-selected={inside}
          aria-label={[formatAddress(area, address, notation), ...names, shown].join(' ')}
          title={slot ? `${formatAddress(area, address, notation)}  ${names.join(', ')}` : formatAddress(area, address, notation)}
          style={{ gridColumn: `span ${span}` }}
          className={cn('relative flex min-w-0 cursor-cell flex-col justify-center border-e border-b px-2 select-none', slot ? 'bg-foreground/4' : 'text-muted-foreground', hits && slot && (list.some(({ index }) => hits.has(index)) ? 'bg-foreground/10' : '*:opacity-30'), inside && !active && 'bg-primary/14', active && 'z-[1] bg-primary/10 shadow-[inset_0_0_0_2px_var(--primary)]')}
          onPointerDown={(event) => {
            if (event.button || (active && editing !== null)) return;
            event.preventDefault();
            if (editing !== null) commit(editing, 0);
            grid.current?.focus();
            move(address, event.shiftKey);
          }}
          onPointerEnter={(event) => {
            if (event.buttons !== 1 || editing !== null) return;
            setCursor(address);
            setOffer(address !== anchor);
            onSelect(slot?.index ?? null);
          }}
          onDoubleClick={() => edit()}
          onContextMenu={(event) => {
            // 적고 있는 칸에서는 글자를 다루는 원래 메뉴를 쓴다
            if (event.target instanceof HTMLInputElement) return event.stopPropagation();
            setOffer(false);
            setAim(address);
            if (!inside) move(address);
          }}
        >
          {active && editable && list.length === 1 && editing === null && (anchor === cursor || filling) && (
            <span
              className="absolute -end-1 -bottom-1 z-[2] size-2.5 cursor-crosshair rounded-[3px] border border-card bg-primary"
              title={t('끌어서 옆이나 아래로 채우기', 'Drag to fill the cells beside or below')}
              onPointerDown={(event) => {
                event.preventDefault();
                event.stopPropagation();
                const point = points[slot!.index]!;
                const now = viewOf(point);
                // 앞줄에서 이어진 항목이면 이 줄에서만 채운다
                setAnchor(address - Math.min(slot!.offset, address % columns));
                gripped.current = cursor;
                setFilling((now?.held && withValue(point, text(point))) || point);
              }}
            />
          )}
          {active && editing !== null ? (
            <input
              autoFocus
              aria-label={t('값', 'Value')}
              className="digits absolute inset-0 z-[2] w-full bg-field px-2 text-end text-[13px] shadow-[inset_0_0_0_2px_var(--primary)] outline-none"
              value={editing}
              onChange={(event) => setEditing(event.target.value)}
              onBlur={() => editing !== null && commit(editing, 0)}
              onKeyDown={(event) => {
                if (composing(event)) return;
                // 되돌리기는 맵이 아니라 적고 있는 글자에 쓴다
                if ((event.metaKey || event.ctrlKey) && event.code === 'KeyZ') return event.stopPropagation();
                if (event.key === 'Enter' || event.key === 'Tab') {
                  event.preventDefault();
                  event.stopPropagation();
                  commit(editing, event.key === 'Enter' ? (event.shiftKey ? -columns : columns) : event.shiftKey ? -1 : 1);
                } else if (event.key === 'Escape') {
                  typing.current = null;
                  setEditing(null);
                  grid.current?.focus();
                }
              }}
            />
          ) : (
            slot && (
              <>
                <span className={cn('digits truncate text-end text-[13.5px] leading-5 font-medium', !viewOf(points[slot.index]!) && points[slot.index]!.source && points[slot.index]!.source!.kind !== 'fixed' && 'text-xs font-normal text-muted-foreground')}>{shown}</span>
                <span className="flex items-center gap-1 text-[11px] leading-4 text-muted-foreground">
                  {live && !viewOf(points[slot.index]!) && <span className="size-1.5 shrink-0 rounded-full bg-warning" role="img" aria-label={t('저장 안 함', 'Unsaved')} title={t('저장하면 서버에 반영됩니다', 'Save to apply it to the server')} />}
                  {viewOf(points[slot.index]!)?.held && <LockIcon className="size-2.5 shrink-0 text-warning" aria-label={t('고정됨', 'Held')} />}
                  <span className="truncate">{names.join(' / ')}</span>
                </span>
              </>
            )
          )}
        </div>,
      );
      column += span;
    }
    return (
      <div key={row} role="row" className="absolute inset-x-0 grid" style={{ ...template, top: row * ROW, height: ROW }}>
        <div role="rowheader" className="caption digits sticky start-0 z-[3] flex items-center justify-end border-e border-b bg-card px-2 font-medium">
          {formatAddress(area, row * columns, notation)}
        </div>
        {cells}
      </div>
    );
  };

  return (
    <section className="panel flex min-h-0 min-w-0 flex-1 flex-col" aria-label={t('시트', 'Sheet')}>
      <div className="flex min-h-11 shrink-0 flex-wrap items-center gap-x-3 gap-y-1 border-b px-4 py-1">
        <input
          aria-label={t('주소로 이동', 'Go to address')}
          title={t('주소로 이동', 'Go to address')}
          className="digits h-8 w-24 rounded-lg border border-input bg-field px-2.5 text-[13px] outline-none focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/20"
          value={target ?? formatAddress(area, cursor, notation)}
          onFocus={(event) => event.target.select()}
          onChange={(event) => setTarget(event.target.value)}
          onBlur={() => setTarget(null)}
          onKeyDown={(event) => {
            if (event.key === 'Escape') grid.current?.focus();
            if (event.key !== 'Enter') return;
            const parsed = parseAddress(event.currentTarget.value, notation);
            if (!parsed) return fail(`cannot read address "${event.currentTarget.value}"`);
            setTarget(null);
            open(parsed.area ?? area, parsed.address);
            grid.current?.focus();
          }}
        />
        <p className="flex min-w-28 flex-1 items-baseline gap-2 text-[13px]">
          {here.length ? (
            <>
              <span className="truncate font-medium">{here.map((point) => point.name).join(' / ')}</span>
              <span className="truncate text-xs text-muted-foreground">{[here[0]!.type, here[0]!.unit, here[0]!.description].filter(Boolean).join('  ')}</span>
            </>
          ) : (
            <span className="truncate text-xs text-muted-foreground">{editable ? t('빈 칸입니다. 값을 입력하면 항목이 만들어집니다', 'Empty. Type a value to create a point') : t('빈 칸입니다', 'Empty')}</span>
          )}
        </p>
        {editable && !bits && here.length < 2 && !(detailed && here.length && !offer) && (
          <Select
            className="w-28 [&_select]:h-8"
            aria-label={t('타입', 'Type')}
            value={here[0]?.type ?? wanted}
            onChange={(type) => {
              setWanted(type);
              if (type) changeType(type);
              grid.current?.focus();
            }}
            options={[...(here.length ? [] : [{ value: '' as const, label: t('자동', 'Auto') }]), ...TYPES.filter((type) => type !== 'bool').map((type) => ({ value: type, label: type }))]}
          />
        )}
        {editable && here.length === 1 && ordered && !detailed && (
          <Select
            className="w-28 [&_select]:h-8"
            aria-label={t('순서', 'Order')}
            value={here[0]!.order ?? ''}
            onChange={(order) => {
              setHere({ order: order || undefined });
              grid.current?.focus();
            }}
            options={[{ value: '' as const, label: `(${isMultiWord(here[0]!.type) ? map.order : (map.order16 ?? 'AB')})` }, ...(isMultiWord(here[0]!.type) ? ORDERS : ORDERS16).map((order: Order) => ({ value: order, label: order }))]}
          />
        )}
        {held && (
          <Button size="xs" variant="outline" onClick={() => void put([[cursor, '']])}>
            {t('고정 풀기', 'Release')}
          </Button>
        )}
        {live && !bits && (
          <Select
            className="w-36 [&_select]:h-8"
            aria-label={t('보는 방식', 'Show as')}
            value={format}
            onChange={setFormat}
            options={[
              { value: 'value', label: t('실제 값', 'Actual value') },
              { value: 'dec', label: t('레지스터 10진', 'Registers, decimal') },
              { value: 'hex', label: t('레지스터 16진', 'Registers, hex') },
              { value: 'bin', label: t('레지스터 2진', 'Registers, binary') },
            ]}
          />
        )}
      </div>
      <RightClick entries={entries} finalFocus={() => focusAfterMenu() ?? grid.current?.querySelector('input') ?? grid.current} onContextMenuCapture={() => setAim(null)} ref={grid} dir="ltr" role="grid" tabIndex={0} aria-rowcount={rows} aria-colcount={columns} aria-activedescendant={`cell-${cursor}`} aria-label={areaName(area, t)} className="min-h-0 flex-1 overflow-auto outline-none" onKeyDown={onKeyDown} onCopy={onCopy} onPaste={onPaste}>
        <div className="caption digits sticky top-0 z-[4] grid h-8 bg-card" style={{ ...template, minWidth: width }}>
          <span className="sticky start-0 border-e border-b bg-card" />
          {Array.from({ length: columns }, (_, column) => (
            <span key={column} className="flex items-center justify-center border-e border-b font-medium">
              +{notation === 'hex' ? column.toString(16).toUpperCase() : column}
            </span>
          ))}
        </div>
        <div className="relative" style={{ height: rows * ROW, minWidth: width }}>
          {Array.from({ length: Math.max(0, last - first) }, (_, at) => renderRow(first + at))}
          {offer && !filling && editable && !bits && editing === null && (box.left !== box.right || box.top !== box.bottom) && (
            <div
              role="group"
              aria-label={t('고른 칸 채우기', 'Fill the selected cells')}
              className="absolute z-[4] mt-1.5 flex w-max max-w-[330px] flex-wrap gap-1 rounded-xl border bg-popover p-1.5 shadow-lg"
              style={{ top: (box.bottom + 1) * ROW, ...(box.left < columns / 2 ? { left: `calc(68px + (100% - 68px) * ${box.left / columns})` } : { right: `calc((100% - 68px) * ${(columns - box.right - 1) / columns})` }) }}
            >
              {FILLS.map((type) => [type, countIn(runs(), type)] as const)
                .filter(([, count]) => count)
                .map(([type, count]) => (
                  <Button key={type} size="xs" variant="ghost" className="digits" onClick={() => changeType(type)}>
                    {type} × {count}
                  </Button>
                ))}
            </div>
          )}
        </div>
      </RightClick>
      <div className="flex h-10 shrink-0 items-center gap-1 overflow-x-auto border-t px-2" role="tablist" aria-label={t('영역', 'Area')}>
        {SHEETS.map((value) => (
          <button key={value} role="tab" aria-selected={value === area} className={cn('flex h-7 shrink-0 items-center gap-1.5 rounded-lg px-3 text-xs font-medium outline-none focus-visible:ring-2 focus-visible:ring-ring', value === area ? 'chosen' : 'text-muted-foreground hover:bg-foreground/5')} onClick={() => { open(value); grid.current?.focus(); }}>
            {areaName(value, t)}
            <span className="digits text-muted-foreground">{points.filter((point, index) => point.area === value && (!hits || hits.has(index))).length}</span>
          </button>
        ))}
      </div>
    </section>
  );
}
