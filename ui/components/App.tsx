'use client';

import { cn } from 'cn';
import { ActivityIcon, FolderOpenIcon, PlugIcon, SettingsIcon, TriangleAlertIcon } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Compare } from '@/components/Compare';
import { Confirm, Empty, Field, Note, type Question, Select } from '@/components/common';
import { Devices, type Scope } from '@/components/Devices';
import { Editor } from '@/components/Editor';
import { ImportDialog, McpDialog, NewMapDialog } from '@/components/dialogs';
import { Log } from '@/components/Log';
import { Sidebar } from '@/components/Sidebar';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { Variants } from '@/components/Variants';
import { appInfo, call, chooseWorkspace, type Info, openSample } from '@/lib/api';
import { change, type Draft, isDirty, startDraft } from '@/lib/edit';
import { isStale, revisionOf, rootOf } from '@/lib/devices';
import { readDrafts, writeDrafts } from '@/lib/drafts';
import { explain } from '@/lib/messages';
import { usePoll } from '@/lib/poll';
import { usePreferences } from '@/lib/preferences';
import { type Protocol, ProtocolsProvider } from '@/lib/protocols';
import { type BaseMap, isVariant, type MapDetails, type Point, type Snapshot } from '@/lib/types';

type View = 'edit' | 'variants' | 'devices' | 'compare';
type Dialogs = 'new' | 'import' | 'mcp' | 'settings' | null;

export function App() {
  const { t, language, theme, setLanguage, setTheme } = usePreferences();
  const [info, setInfo] = useState<Info | null>(null);
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [details, setDetails] = useState<MapDetails | null>(null);
  const [drafts, setDrafts] = useState<Record<string, Draft>>({});
  const [view, setView] = useState<View>('edit');
  const [device, setDevice] = useState<string | null>(null);
  const [scope, setScope] = useState<Scope>('family');
  const [reader, setReader] = useState<string | null>(null);
  const [targets, setTargets] = useState<string[] | null>(null);
  const [method, setMethod] = useState<'map' | 'file'>('map');
  const [traffic, setTraffic] = useState({ open: false, device: '' });
  const [preferred, setPreferred] = useState<Record<string, string>>({});
  const [dialog, setDialog] = useState<Dialogs>(null);
  const [message, setMessage] = useState<{ text: string; bad: boolean } | null>(null);
  const [question, setQuestion] = useState<Question | null>(null);
  const [protocols, setProtocols] = useState<Protocol[]>([]);
  const workspace = info?.workspace ?? null;

  const say = useCallback((text: string) => setMessage({ text, bad: false }), []);
  const fail = useCallback((error: unknown) => setMessage({ text: explain(error, language), bad: true }), [language]);
  useEffect(() => {
    if (!message || message.bad) return;
    const timer = setTimeout(() => setMessage(null), 4000);
    return () => clearTimeout(timer);
  }, [message]);

  // 편집은 저장하기 전에도 폴더별로 남겨, 앱을 끄거나 다른 폴더를 열어도 사라지지 않는다
  const enter = useCallback((next: Info) => {
    setDrafts(next.workspace ? readDrafts(next.workspace) : {});
    setInfo(next);
  }, []);
  useEffect(() => {
    appInfo().then(enter, (error) => setMessage({ text: String(error), bad: true }));
  }, [enter]);
  useEffect(() => {
    if (workspace && !writeDrafts(workspace, drafts))
      setMessage({ text: t('편집이 커서 임시 보관하지 못했습니다. 앱을 닫기 전에 저장하세요', 'These edits are too large to keep as a backup. Save before closing the app'), bad: true });
  }, [workspace, drafts, t]);

  useEffect(() => {
    if (workspace) call<{ protocols: Protocol[] }>('protocols').then(({ protocols }) => setProtocols(protocols), fail);
  }, [workspace, fail]);

  const refresh = useCallback(async () => {
    try {
      setSnapshot(await call<Snapshot>('snapshot'));
    } catch (error) {
      fail(error);
    }
  }, [fail]);
  usePoll(refresh, 1000, workspace !== null);

  const summary = snapshot?.maps.find((map) => map.id === selected) ?? null;
  useEffect(() => {
    if (!snapshot || summary) return;
    const last = localStorage.getItem(`last:${workspace}`);
    setSelected((snapshot.maps.find((map) => map.id === last) ?? snapshot.maps[0])?.id ?? null);
  }, [snapshot, summary, workspace]);
  const pick = (id: string) => {
    setSelected(id);
    // 다른 맵을 고르면 기기와 비교도 그 맵을 따라간다
    setDevice(null);
    setReader(null);
    setTargets(null);
    localStorage.setItem(`last:${workspace}`, id);
  };

  const revision = useMemo(() => revisionOf(snapshot?.maps ?? [], selected), [snapshot, selected]);

  const latest = useRef(0);
  const load = useCallback(
    async (id: string) => {
      const ticket = ++latest.current;
      try {
        const next = await call<MapDetails>('get_map', { id });
        if (ticket !== latest.current) return;
        setDetails(next);
        const map = next.map;
        if (isVariant(map) || !next.rev) return;
        const rev = next.rev;
        setDrafts((drafts) => {
          const draft = drafts[id];
          return draft && (isDirty(draft) || draft.rev === rev) ? drafts : { ...drafts, [id]: startDraft(map, rev) };
        });
      } catch (error) {
        fail(error);
      }
    },
    [fail],
  );
  useEffect(() => {
    if (selected && revision) void load(selected);
    else setDetails(null);
  }, [selected, revision, load]);

  const dirty = useMemo(() => (snapshot?.maps ?? []).map((map) => map.id).filter((id) => drafts[id] && isDirty(drafts[id])).join(), [drafts, snapshot]);
  const tellDirty = useCallback(() => call('set_dirty', { ids: dirty ? dirty.split(',') : [] }), [dirty]);
  useEffect(() => {
    if (workspace) void tellDirty().catch(() => {});
  }, [tellDirty, workspace]);
  // 엔진은 한동안 소식이 없으면 앱이 끝난 것으로 보고 편집 중 표시를 지운다
  usePoll(tellDirty, 5000, workspace !== null);

  const current = details && details.map.id === selected ? details : null;
  const draft = selected && current && !isVariant(current.map) ? drafts[selected] : undefined;

  const save = async (rev: string) => {
    if (!draft) return;
    try {
      const saved = await call<MapDetails>('save_map', { map: draft.map, expectedRev: rev });
      setDrafts((drafts) => {
        const now = drafts[draft.map.id];
        if (!now || isVariant(saved.map) || !saved.rev) return drafts;
        return { ...drafts, [draft.map.id]: { ...now, saved: draft.map, rev: saved.rev } };
      });
      say(saved.issues.length ? t('저장했습니다. 문제를 고치기 전에는 기기에 반영되지 않습니다', 'Saved. Devices keep the previous map until the problems are fixed') : t('저장했습니다', 'Saved'));
      await refresh();
    } catch (error) {
      fail(error);
    }
  };

  const openFolder = async (open: () => Promise<string | null>) => {
    try {
      if (!(await open())) return;
      setSelected(null);
      setDevice(null);
      setReader(null);
      setTargets(null);
      setScope('family');
      setTraffic({ open: false, device: '' });
      setDetails(null);
      setSnapshot(null);
      setMessage(null);
      enter(await appInfo());
    } catch (error) {
      fail(error);
    }
  };

  const createMap = async (map: BaseMap, protocol?: string) => {
    await call('save_map', { map, create: true });
    await refresh();
    if (protocol) setPreferred((preferred) => ({ ...preferred, [map.id]: protocol }));
    pick(map.id);
    setView('edit');
    setDialog(null);
  };

  const removeMap = (id: string) =>
    setQuestion({
      title: t('맵을 삭제할까요?', 'Delete this map?'),
      body: t(`maps/${id}.yaml 파일을 지웁니다. 되돌릴 수 없습니다.`, `This removes maps/${id}.yaml and cannot be undone.`),
      action: t('삭제', 'Delete'),
      run: () =>
        void call('delete_map', { id })
          .then(() => {
            setDrafts(({ [id]: _, ...rest }) => rest);
            return refresh();
          })
          .catch(fail),
    });

  if (!info) return <Empty title={message?.text ?? ''} />;
  if (!workspace)
    return (
      <Empty title={t('메모리 맵을 만들고 실제 기기처럼 띄웁니다', 'Create memory maps and run them like real devices')}>
        <p>
          {t(
            '맵은 고른 폴더에 YAML 파일로 저장됩니다. 처음이라면 예시로 시작해 보세요. 문서 폴더에 FieldMock 폴더를 만듭니다.',
            'Maps are stored as YAML files in a folder you choose. New here? Start with the example, which creates a FieldMock folder in Documents.',
          )}
        </p>
        <div className="flex gap-2">
          <Button onClick={() => void openFolder(openSample)}>{t('예시로 시작', 'Start with the example')}</Button>
          <Button variant="outline" onClick={() => void openFolder(chooseWorkspace)}>
            {t('폴더 열기', 'Open a folder')}
          </Button>
        </div>
        {message && <Note tone="error">{message.text}</Note>}
      </Empty>
    );

  const stale = draft && summary && isDirty(draft) && draft.rev !== summary.rev;
  const maps = snapshot?.maps ?? [];
  const devices = snapshot?.devices ?? [];
  const root = selected && rootOf(maps, selected);
  const family = devices.filter((device) => rootOf(maps, device.config.map) === root);
  const running = family.filter((device) => device.running).length;
  const outdated = family.filter(isStale).length;
  const base = summary?.base ? maps.find((map) => map.id === summary.base) : null;
  const views: [View, string][] = [
    ['edit', t('맵', 'Map')],
    ['variants', t('변형', 'Variants')],
    ['devices', family.length ? t(`기기 ${running}/${family.length}`, `Devices ${running}/${family.length}`) : t('기기', 'Devices')],
    ['compare', t('비교', 'Compare')],
  ];
  const openDevice = (id: string) => {
    const map = devices.find((device) => device.config.id === id)?.config.map;
    if (map && rootOf(maps, map) !== root) setScope('all');
    setDevice(id);
    setView('devices');
  };
  const compare = (reader: string | null, ids: string[]) => {
    setReader(reader);
    setTargets(ids);
    setMethod('map');
    setView('compare');
  };

  return (
    <ProtocolsProvider value={protocols}>
    <div className="flex h-screen flex-col">
      <header className="flex h-11 shrink-0 items-center gap-2 border-b bg-card px-2">
        <Button variant="ghost" size="sm" className="min-w-0 shrink" title={t(`${workspace} — 다른 폴더 열기`, `${workspace} — open another folder`)} onClick={() => void openFolder(chooseWorkspace)}>
          <FolderOpenIcon />
          <span className="truncate">{workspace.split(/[\\/]/).filter(Boolean).at(-1)}</span>
        </Button>
        <div className="flex-1" />
        <Button variant="ghost" size="sm" onClick={() => setDialog('mcp')}>
          <PlugIcon />
          {t('AI 연결 (MCP)', 'Connect AI (MCP)')}
        </Button>
        <Button variant="ghost" size="sm" onClick={() => setDialog('settings')}>
          <SettingsIcon />
          {t('설정', 'Settings')}
        </Button>
      </header>

      <div className="flex min-h-0 flex-1">
        <Sidebar snapshot={snapshot} selected={selected} dirty={dirty.split(',')} onSelect={pick} onNew={() => setDialog('new')} onImport={() => setDialog('import')} onDelete={removeMap} />
        <main className="flex min-w-0 flex-1 flex-col">
          {summary && (
            <div className="flex flex-col border-b bg-card">
              <div className="flex min-h-9 flex-wrap items-center gap-x-3 gap-y-1 px-3 pt-1.5">
                <h1 className="min-w-0 truncate text-base font-semibold">{summary.name}</h1>
                {summary.base && (
                  <span className="text-xs text-muted-foreground">
                    {t('기준 맵:', 'Based on')}{' '}
                    <button className="underline underline-offset-2" onClick={() => pick(summary.base!)}>
                      {base?.name ?? summary.base}
                    </button>
                  </span>
                )}
                {draft && <span className={cn('text-xs', isDirty(draft) ? 'text-warning' : 'text-muted-foreground')}>{isDirty(draft) ? t('저장 안 함', 'Unsaved') : t('저장됨', 'Saved')}</span>}
                {summary.issues > 0 && (
                  <button className="flex items-center gap-1 text-xs text-destructive" onClick={() => setView('edit')}>
                    <TriangleAlertIcon className="size-3" aria-hidden />
                    {t(`문제 ${summary.issues}개`, `${summary.issues} problem(s)`)}
                  </button>
                )}
                {outdated > 0 && (
                  <button className="flex items-center gap-1 text-xs text-warning" onClick={() => openDevice(family.find(isStale)!.config.id)}>
                    <TriangleAlertIcon className="size-3" aria-hidden />
                    {t(`기기 ${outdated}대는 이전 맵으로 실행 중`, `${outdated} device(s) still run the previous map`)}
                  </button>
                )}
                <Button size="sm" variant="ghost" className="ml-auto text-muted-foreground" onClick={() => removeMap(summary.id)}>
                  {t('맵 삭제', 'Delete map')}
                </Button>
              </div>
              <nav className="flex h-9 items-stretch px-1" aria-label={t('화면', 'Views')}>
                {views.map(([value, label]) => (
                  <button
                    key={value}
                    aria-current={view === value ? 'page' : undefined}
                    className={cn('px-3 text-[13px] outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset', view === value ? 'font-semibold shadow-[inset_0_-2px_0_var(--primary)]' : 'text-muted-foreground')}
                    onClick={() => setView(value)}
                  >
                    {label}
                  </button>
                ))}
                <button
                  aria-pressed={traffic.open}
                  className={cn('ml-auto flex items-center gap-1.5 px-3 text-[13px] outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset', traffic.open ? 'text-foreground' : 'text-muted-foreground')}
                  onClick={() => setTraffic(({ open, device }) => ({ open: !open, device }))}
                >
                  <ActivityIcon className="size-3.5" aria-hidden />
                  {traffic.open ? t('통신 접기', 'Hide traffic') : t('통신 보기', 'Show traffic')}
                </button>
              </nav>
            </div>
          )}
          <div className="min-h-0 flex-1">
            {!current ? (
              <Empty title={snapshot?.maps.length === 0 ? t('첫 맵을 만들어 보세요', 'Create your first map') : ''}>
                {snapshot?.maps.length === 0 && (
                  <>
                    <p>{t('맵에는 기기가 가진 주소와 값을 적습니다. 직접 만들거나 규격서의 표를 CSV 로 가져올 수 있습니다.', 'A map lists the addresses and values of a device. Write one yourself or import the table of a datasheet as CSV.')}</p>
                    <div className="flex gap-2">
                      <Button onClick={() => setDialog('new')}>{t('새 맵', 'New map')}</Button>
                      <Button variant="outline" onClick={() => setDialog('import')}>
                        {t('CSV 가져오기', 'Import CSV')}
                      </Button>
                    </div>
                  </>
                )}
              </Empty>
            ) : view === 'edit' ? (
              <Editor
                key={current.map.id}
                details={current}
                draft={draft}
                devices={devices}
                stale={!!stale}
                onDraft={(update) => setDrafts((drafts) => (drafts[current.map.id] ? { ...drafts, [current.map.id]: update(drafts[current.map.id]!) } : drafts))}
                onSave={(force) => void save(force && summary ? summary.rev : (draft?.rev ?? ''))}
                onRevert={() => {
                  setDrafts(({ [current.map.id]: _, ...rest }) => rest);
                  void load(current.map.id);
                }}
                onDetach={() =>
                  current.resolved &&
                  void call('save_map', { map: current.resolved, expectedRev: current.rev })
                    .then(refresh)
                    .catch(fail)
                }
                say={say}
                fail={fail}
              />
            ) : view === 'variants' ? (
              <Variants
                key={current.map.id}
                details={current}
                unsaved={!!draft && isDirty(draft)}
                devices={devices}
                refresh={refresh}
                fail={fail}
                onDevices={openDevice}
                onCompare={(ids) => compare(current.map.id, ids)}
              />
            ) : (
              view === 'devices' && (
                <Devices
                  snapshot={snapshot}
                  map={summary}
                  scope={scope}
                  onScope={setScope}
                  selected={device}
                  onSelect={setDevice}
                  wanted={root ? preferred[root] : undefined}
                  refresh={refresh}
                  ask={setQuestion}
                  fail={fail}
                  onCompare={(id) => compare(null, [id])}
                  onTraffic={(id) => setTraffic({ open: true, device: id })}
                />
              )
            )}
            {/* 다른 화면을 다녀와도 비교 결과가 남는다 */}
            {current && (
              <div className={cn('h-full', view !== 'compare' && 'hidden')}>
                <Compare
                  key={workspace}
                  snapshot={snapshot}
                  reader={maps.find((map) => map.id === reader)?.id ?? root ?? ''}
                  onReader={(id) => {
                    setReader(id);
                    setTargets(null);
                  }}
                  targets={targets}
                  mode={method}
                  onMode={setMethod}
                  onTargets={setTargets}
                  refresh={refresh}
                  fail={fail}
                  onDevice={openDevice}
                />
              </div>
            )}
          </div>
          {traffic.open && (
            <Log key={workspace} total={snapshot?.frames ?? 0} devices={devices} device={traffic.device === '?' || devices.some((device) => device.config.id === traffic.device) ? traffic.device : ''} onDevice={(device) => setTraffic({ open: true, device })} onClose={() => setTraffic({ open: false, device: traffic.device })} fail={fail} />
          )}
        </main>
      </div>

      <footer role="status" className={cn('flex min-h-6 shrink-0 items-center gap-3 border-t bg-card px-3 text-xs', message?.bad ? 'py-1 text-[13px] text-destructive' : 'text-muted-foreground')}>
        <span className="min-w-0 flex-1 break-words">{message?.text ?? (view === 'edit' && draft ? t('Ctrl/⌘+S 저장 · Ctrl/⌘+Z 되돌리기 · 스프레드시트에서 복사해 붙여넣기', 'Ctrl/⌘+S to save · Ctrl/⌘+Z to undo · paste rows from a spreadsheet') : '')}</span>
        {message?.bad && (
          <button className="shrink-0 underline" onClick={() => setMessage(null)}>
            {t('닫기', 'Dismiss')}
          </button>
        )}
      </footer>

      <NewMapDialog open={dialog === 'new'} onClose={() => setDialog(null)} snapshot={snapshot} copyFrom={current?.resolved ?? null} onCreate={createMap} />
      <ImportDialog
        open={dialog === 'import'}
        onClose={() => setDialog(null)}
        snapshot={snapshot}
        target={draft?.map ?? null}
        onCreate={createMap}
        onAppend={(points: Point[]) => {
          if (!draft) return;
          setDrafts((drafts) => ({ ...drafts, [draft.map.id]: change(draft, { ...draft.map, points: [...draft.map.points, ...points] }) }));
          setView('edit');
          setDialog(null);
        }}
      />
      <McpDialog open={dialog === 'mcp'} onClose={() => setDialog(null)} info={info} />
      <Dialog open={dialog === 'settings'} onOpenChange={(open) => !open && setDialog(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{t('설정', 'Settings')}</DialogTitle>
          </DialogHeader>
          <Field label={t('언어', 'Language')}>
            <Select
              value={language}
              onChange={setLanguage}
              options={[
                { value: 'ko', label: '한국어' },
                { value: 'en', label: 'English' },
              ]}
            />
          </Field>
          <Field label={t('테마', 'Theme')}>
            <Select
              value={theme}
              onChange={setTheme}
              options={[
                { value: 'system', label: t('시스템 설정', 'System') },
                { value: 'light', label: t('밝게', 'Light') },
                { value: 'dark', label: t('어둡게', 'Dark') },
              ]}
            />
          </Field>
          <p className="text-xs text-muted-foreground">FieldMock {info.version}</p>
        </DialogContent>
      </Dialog>
      <Confirm question={question} onClose={() => setQuestion(null)} />
    </div>
    </ProtocolsProvider>
  );
}
