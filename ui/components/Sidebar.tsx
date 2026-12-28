'use client';

import { cn } from 'cn';
import { FileUpIcon, PlusIcon, Trash2Icon } from 'lucide-react';
import { useMemo, useState } from 'react';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { explain } from '@/lib/messages';
import { usePreferences } from '@/lib/preferences';
import { MODBUS, useProtocols } from '@/lib/protocols';
import type { MapSummary, Snapshot } from '@/lib/types';

export function Sidebar(props: {
  snapshot: Snapshot | null;
  selected: string | null;
  dirty: string[];
  onSelect: (id: string) => void;
  onNew: () => void;
  onImport: () => void;
  onDelete: (id: string) => void;
}) {
  const { t, language } = usePreferences();
  const { snapshot, selected, dirty } = props;
  const protocols = useProtocols();
  const kind = (map: MapSummary) => (map.family && map.family !== MODBUS ? `${protocols.find((protocol) => protocol.family === map.family)?.name ?? map.family} · ` : '');
  const [search, setSearch] = useState('');

  const rows = useMemo(() => {
    const maps = snapshot?.maps ?? [];
    const out: { map: MapSummary; depth: number }[] = [];
    const add = (map: MapSummary, depth: number) => {
      if (out.some((row) => row.map.id === map.id)) return;
      out.push({ map, depth });
      for (const child of maps) if (child.base === map.id) add(child, depth + 1);
    };
    for (const map of maps) if (!map.base || !maps.some((other) => other.id === map.base)) add(map, 0);
    for (const map of maps) add(map, 0);
    const wanted = search.trim().toLowerCase();
    return wanted ? out.filter(({ map }) => `${map.id} ${map.name}`.toLowerCase().includes(wanted)) : out;
  }, [snapshot, search]);

  return (
    <aside className="flex w-60 shrink-0 flex-col border-r bg-sidebar">
      <div className="flex gap-1.5 p-2">
        <Button size="sm" className="flex-1" onClick={props.onNew}>
          <PlusIcon />
          {t('새 맵', 'New map')}
        </Button>
        <Button size="sm" variant="outline" onClick={props.onImport}>
          <FileUpIcon />
          CSV
        </Button>
      </div>
      <div className="px-2 pb-2">
        <Input className="h-7" type="search" placeholder={t('맵 찾기', 'Find a map')} aria-label={t('맵 찾기', 'Find a map')} value={search} onChange={(event) => setSearch(event.target.value)} />
      </div>
      <ul className="min-h-0 flex-1 overflow-y-auto px-1.5 pb-2">
        {rows.map(({ map, depth }) => (
          <li key={map.id} className="group relative">
            <button
              className={cn('w-full rounded-md py-1.5 pr-8 pl-2 text-left text-[13px] outline-none hover:bg-sidebar-accent focus-visible:ring-2 focus-visible:ring-ring', selected === map.id && 'bg-sidebar-accent font-medium')}
              style={{ paddingLeft: 8 + depth * 14 }}
              aria-current={selected === map.id}
              onClick={() => props.onSelect(map.id)}
            >
              <span className="block truncate">
                {map.name}
                {dirty.includes(map.id) && <span className="text-warning"> · {t('저장 안 함', 'unsaved')}</span>}
              </span>
              <span className={cn('block truncate text-[11px] font-normal text-muted-foreground', (map.error || map.issues > 0) && 'text-destructive')}>
                {map.error ? explain(map.error, language) : map.issues ? t(`문제 ${map.issues}개`, `${map.issues} problem(s)`) : kind(map) + t(`${map.id} · 항목 ${map.points}개`, `${map.id} · ${map.points} points`)}
              </span>
            </button>
            <Button
              variant="ghost"
              size="icon-xs"
              className="absolute top-2 right-1.5 opacity-0 group-hover:opacity-100 focus-visible:opacity-100"
              aria-label={t(`${map.name} 삭제`, `Delete ${map.name}`)}
              onClick={() => props.onDelete(map.id)}
            >
              <Trash2Icon />
            </Button>
          </li>
        ))}
        {snapshot?.brokenMaps.map((map) => (
          <li key={map.id} className="group relative py-1.5 pr-8 pl-2 text-[13px]" title={map.error}>
            <span className="block truncate">{map.id}.yaml</span>
            <span className="block text-[11px] break-words text-destructive">
              {t('읽을 수 없습니다: ', 'Cannot be read: ')}
              {map.error}
            </span>
            <Button variant="ghost" size="icon-xs" className="absolute top-2 right-1.5 opacity-0 group-hover:opacity-100 focus-visible:opacity-100" aria-label={t(`${map.id} 삭제`, `Delete ${map.id}`)} onClick={() => props.onDelete(map.id)}>
              <Trash2Icon />
            </Button>
          </li>
        ))}
      </ul>
    </aside>
  );
}
