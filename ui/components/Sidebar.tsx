'use client';

import { cn } from 'cn';
import { ChevronsUpDownIcon, CircleHelpIcon, CopyPlusIcon, FileUpIcon, FolderIcon, GitBranchIcon, PanelLeftCloseIcon, PanelLeftOpenIcon, PlugIcon, PlusIcon, Rows3Icon, SettingsIcon, SparklesIcon, Trash2Icon, TriangleAlertIcon } from 'lucide-react';
import { useMemo, useState } from 'react';
import { Button } from '@/components/ui/button';
import { RightClick } from '@/components/ui/context-menu';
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
  onDuplicate: (id: string) => void;
  onVariants: (id: string) => void;
  workspace: string;
  onFolder: () => void;
  assistant: boolean;
  onAssistant: () => void;
  onMcp: () => void;
  onSettings: () => void;
  onHelp: () => void;
}) {
  const { t, language } = usePreferences();
  const { snapshot, selected, dirty } = props;
  const protocols = useProtocols();
  const kind = (map: MapSummary) => {
    if (!map.family || map.family === MODBUS) return map.id;
    // 한 주소 체계를 여러 프로토콜이 함께 쓰면 서버의 것을 보인다
    const own = snapshot?.devices.find((device) => device.config.map === map.id)?.config.protocol;
    const fits = protocols.filter((protocol) => protocol.family === map.family);
    return (fits.find(({ id }) => id === own) ?? fits[0])?.name ?? map.family;
  };
  const faulty = (id: string) => snapshot?.devices.some((device) => device.fault && device.config.map === id);
  const running = (id: string) => snapshot?.devices.filter((device) => device.running && device.config.map === id).length ?? 0;
  const [search, setSearch] = useState('');
  const [folded, setFolded] = useState(() => localStorage.getItem('sidebar') === 'off');
  const fold = (folded: boolean) => {
    setFolded(folded);
    setSearch('');
    localStorage.setItem('sidebar', folded ? 'off' : 'on');
  };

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
    return wanted ? out.filter(({ map }) => `${map.id} ${map.name} ${map.description}`.toLowerCase().includes(wanted)) : out;
  }, [snapshot, search]);

  const tools = [
    { icon: <SparklesIcon />, label: t('AI에게 맡기기', 'Ask AI'), run: props.onAssistant, on: props.assistant },
    { icon: <PlugIcon />, label: t('다른 AI 앱 연결', 'Connect other AI apps'), run: props.onMcp },
    { icon: <SettingsIcon />, label: t('설정', 'Settings'), run: props.onSettings },
    { icon: <CircleHelpIcon />, label: t('도움말', 'Help'), run: props.onHelp },
  ];
  const entriesOf = (map: MapSummary) => [
    { label: t('복제하기', 'Duplicate'), icon: <CopyPlusIcon />, disabled: !!map.error, run: () => props.onDuplicate(map.id) },
    { label: t('바꿔서 복제', 'Duplicate with changes'), icon: <GitBranchIcon />, disabled: !!map.error, run: () => props.onVariants(map.id) },
    null,
    { label: t('맵 삭제', 'Delete map'), icon: <Trash2Icon />, danger: true, run: () => props.onDelete(map.id) },
  ];
  const runningText = (id: string) => (faulty(id) ? t('실행 중 · 장애 재현', 'Running · simulating a fault') : t('실행 중인 서버 {0}대', '{0} device(s) running', [running(id)]));
  const about = (map: MapSummary) => (map.error ? explain(map.error, language) : map.issues ? t('문제 {0}개', '{0} problem(s)', [map.issues]) : t('항목 {0}개 · {1}', '{0} points · {1}', [map.points, kind(map)]));
  const places = [
    { icon: <FolderIcon className="text-primary" />, label: t('{0} — 다른 폴더 열기', '{0} — open another folder', [props.workspace]), run: props.onFolder },
    { icon: <FileUpIcon />, label: t('파일에서 가져오기', 'Import from a file'), run: props.onImport },
    { icon: <PlusIcon />, label: t('새 맵', 'New map'), run: props.onNew },
  ];
  const toggle = folded ? t('메뉴 펼치기', 'Expand menu') : t('메뉴 접기', 'Collapse menu');

  // macOS 의 창 버튼이 왼쪽 위에 있어 접어도 그만큼은 남긴다
  if (folded)
    return (
      <aside className="flex w-14 shrink-0 flex-col items-center border-e bg-rail mac:w-[84px]">
        <div data-tauri-drag-region className="h-2.5 w-full shrink-0 mac:h-14" />
        <div className="flex shrink-0 flex-col gap-1.5 pb-2.5">
          {places.map(({ icon, label, run }) => (
            <Button key={label} size="icon-sm" variant="ghost" className="text-muted-foreground" aria-label={label} title={label} onClick={run}>
              {icon}
            </Button>
          ))}
        </div>
        {/* 좁아서 이름의 앞 두 글자만 보인다. 전체 이름과 상태는 마우스를 올리면 나온다 */}
        <ul className="flex min-h-0 w-full flex-1 flex-col items-center gap-1.5 overflow-x-hidden overflow-y-auto border-t py-2.5 [scrollbar-width:none]" aria-label={t('맵', 'Map')}>
          {rows.map(({ map }) => {
            const bad = !!map.error || map.issues > 0;
            const on = running(map.id) > 0;
            const text = [map.name, about(map), on && runningText(map.id), dirty.includes(map.id) && t('저장 안 함', 'Unsaved')].filter(Boolean).join('\n');
            return (
              <RightClick key={map.id} render={<li />} entries={entriesOf(map)}>
                <button
                  className={cn('relative grid size-9 place-items-center rounded-lg text-xs font-semibold outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset', selected === map.id ? 'chosen' : 'bg-foreground/4 text-muted-foreground hover:bg-foreground/8 hover:text-foreground')}
                  aria-current={selected === map.id}
                  aria-label={text.replaceAll('\n', ', ')}
                  title={text}
                  onClick={() => props.onSelect(map.id)}
                >
                  {[...map.name.trim()].slice(0, 2).join('')}
                  {bad || faulty(map.id) ? (
                    <TriangleAlertIcon className={cn('absolute -end-1 -top-1 size-3', bad ? 'text-destructive' : 'text-warning')} aria-hidden />
                  ) : (
                    on && <span className="led absolute end-0.5 top-0.5 size-1.5 rounded-full text-success" aria-hidden />
                  )}
                  {dirty.includes(map.id) && <span className="absolute inset-x-2.5 bottom-1 h-0.5 rounded-full bg-warning" aria-hidden />}
                </button>
              </RightClick>
            );
          })}
        </ul>
        <div className="flex w-full shrink-0 flex-col items-center gap-1.5 border-t py-3">
          {tools.map(({ icon, label, run, on }) => (
            <Button key={label} size="icon-sm" variant="ghost" className="text-muted-foreground aria-pressed:chosen aria-pressed:[&_svg]:text-primary" aria-label={label} title={label} aria-pressed={on} onClick={run}>
              {icon}
            </Button>
          ))}
          <Button size="icon-sm" variant="ghost" className="text-muted-foreground" aria-label={toggle} title={toggle} onClick={() => fold(false)}>
            <PanelLeftOpenIcon className="rtl:-scale-x-100" />
          </Button>
        </div>
      </aside>
    );

  return (
    <aside className="flex w-[216px] shrink-0 flex-col border-e bg-rail min-[1100px]:w-[248px]">
      <div data-tauri-drag-region className="h-2.5 shrink-0 mac:h-14" />
      <div className="flex shrink-0 items-center gap-0.5 px-3">
      <button
        className="flex h-10 min-w-0 flex-1 items-center gap-2.5 rounded-lg px-2.5 text-start text-[14.5px] font-semibold tracking-[-0.01em] outline-none hover:bg-foreground/6 focus-visible:ring-2 focus-visible:ring-ring"
        title={t('{0} — 다른 폴더 열기', '{0} — open another folder', [props.workspace])}
        onClick={props.onFolder}
      >
        <FolderIcon className="size-4 shrink-0 text-primary" aria-hidden />
        <span className="min-w-0 flex-1 truncate">{props.workspace.split(/[\\/]/).filter(Boolean).at(-1)}</span>
        <ChevronsUpDownIcon className="size-3 shrink-0 text-muted-foreground" aria-hidden />
      </button>
        <Button size="icon-sm" variant="ghost" className="text-muted-foreground" aria-label={t('파일에서 가져오기', 'Import from a file')} title={t('파일에서 가져오기', 'Import from a file')} onClick={props.onImport}>
          <FileUpIcon />
        </Button>
        <Button size="icon-sm" variant="ghost" className="text-muted-foreground" aria-label={t('새 맵', 'New map')} title={t('새 맵', 'New map')} onClick={props.onNew}>
          <PlusIcon className="size-[18px]" />
        </Button>
      </div>
      <div className="px-3 pt-2.5 pb-2 mac:pt-2">
        <Input type="search" placeholder={t('맵 찾기', 'Find a map')} aria-label={t('맵 찾기', 'Find a map')} value={search} onChange={(event) => setSearch(event.target.value)} />
      </div>
      <ul className="min-h-0 flex-1 space-y-0.5 overflow-y-auto px-3 py-1">
        {rows.map(({ map, depth }) => {
          const Kind = map.base ? GitBranchIcon : Rows3Icon;
          return (
          <RightClick
            key={map.id}
            render={<li />}
            entries={entriesOf(map)}
          >
            <button
              className={cn('flex w-full items-start gap-2.5 rounded-lg py-2 pe-2.5 text-start text-[13.5px] leading-[18px] font-medium outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset', selected === map.id ? 'chosen' : 'text-muted-foreground hover:bg-foreground/4 hover:text-foreground')}
              style={{ paddingInlineStart: 10 + depth * 14 }}
              aria-current={selected === map.id}
              onClick={() => props.onSelect(map.id)}
            >
              <Kind className={cn('mt-px size-4 shrink-0', selected === map.id ? 'text-primary' : 'opacity-70')} aria-hidden />
              <span className="min-w-0 flex-1">
              <span className="flex items-center gap-1.5">
                <span className="min-w-0 flex-1 truncate" title={map.name}>
                  {map.name}
                </span>
                {running(map.id) > 0 && (
                  <span className={cn('digits flex shrink-0 items-center gap-1.5 text-xs font-medium', faulty(map.id) ? 'text-warning' : 'text-success')} title={runningText(map.id)}>
                    {faulty(map.id) ? <TriangleAlertIcon className="size-3" aria-hidden /> : <span className="led size-1.5 rounded-full" aria-hidden />}
                    {running(map.id)}
                  </span>
                )}
              </span>
              {dirty.includes(map.id) && <span className="block text-xs font-medium text-warning">{t('저장 안 함', 'Unsaved')}</span>}
              <span className={cn('block truncate text-xs font-normal text-muted-foreground', (map.error || map.issues > 0) && 'text-destructive')}>
                {about(map)}
              </span>
              </span>
            </button>
          </RightClick>
          );
        })}
        {snapshot?.brokenMaps.map((map) => (
          <li key={map.id} className="group relative py-[7px] pe-8 ps-4 text-[13px] leading-[18px]" title={map.error}>
            <span className="block truncate">{map.id}.yaml</span>
            <span className="block text-xs break-words text-destructive">
              {t('읽을 수 없습니다: ', 'Cannot be read: ')}
              {map.error}
            </span>
            <Button variant="ghost" size="icon-xs" className="absolute top-2 end-1.5 opacity-0 group-hover:opacity-100 focus-visible:opacity-100" aria-label={t('{0} 삭제', 'Delete {0}', [map.id])} onClick={() => props.onDelete(map.id)}>
              <Trash2Icon />
            </Button>
          </li>
        ))}
      </ul>
      <div className="flex flex-col gap-0.5 border-t p-3">
        {tools.map(({ icon, label, run, on }) => (
          <Button key={label} size="sm" variant="ghost" className="h-auto min-h-9 justify-start gap-2.5 px-[9px] text-start text-[13.5px] font-medium whitespace-normal text-muted-foreground aria-pressed:chosen aria-pressed:[&_svg]:text-primary [&_svg]:size-4!" aria-pressed={on} onClick={run}>
            {icon}
            {label}
          </Button>
        ))}
        <Button size="sm" variant="ghost" className="h-auto min-h-9 justify-start gap-2.5 px-[9px] text-start text-[13.5px] font-medium whitespace-normal text-muted-foreground [&_svg]:size-4!" onClick={() => fold(true)}>
          <PanelLeftCloseIcon className="rtl:-scale-x-100" />
          {toggle}
        </Button>
      </div>
    </aside>
  );
}
