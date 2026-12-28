'use client';

import { cn } from 'cn';
import { FolderOpenIcon, PlugIcon, SettingsIcon } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Compare } from '@/components/Compare';
import { Confirm, Empty, Field, Note, type Question, Select } from '@/components/common';
import { Devices } from '@/components/Devices';
import { Editor } from '@/components/Editor';
import { ImportDialog, McpDialog, NewMapDialog } from '@/components/dialogs';
import { Log } from '@/components/Log';
import { Sidebar } from '@/components/Sidebar';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs';
import { Variants } from '@/components/Variants';
import { appInfo, call, chooseWorkspace, type Info, openSample } from '@/lib/api';
import { change, type Draft, isDirty, startDraft } from '@/lib/edit';
import { readDrafts, writeDrafts } from '@/lib/drafts';
import { explain } from '@/lib/messages';
import { usePoll } from '@/lib/poll';
import { usePreferences } from '@/lib/preferences';
import { type Protocol, ProtocolsProvider } from '@/lib/protocols';
import { type BaseMap, isVariant, type MapDetails, type Point, type Snapshot } from '@/lib/types';

type Tab = 'edit' | 'variants' | 'devices' | 'compare' | 'log';
type Dialogs = 'new' | 'import' | 'mcp' | 'settings' | null;

export function App() {
  const { t, language, theme, setLanguage, setTheme } = usePreferences();
  const [info, setInfo] = useState<Info | null>(null);
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [details, setDetails] = useState<MapDetails | null>(null);
  const [drafts, setDrafts] = useState<Record<string, Draft>>({});
  const [tab, setTab] = useState<Tab>('edit');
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
    if (snapshot && !summary) setSelected(snapshot.maps[0]?.id ?? null);
  }, [snapshot, summary]);

  // 기준 맵이 바뀌면 변형의 내용도 바뀌므로 상위 맵의 버전까지 본다
  const revision = useMemo(() => {
    const chain: string[] = [];
    let map = summary;
    while (map && chain.length < 50) {
      chain.push(map.rev);
      const base = map.base;
      map = base ? (snapshot?.maps.find((other) => other.id === base) ?? null) : null;
    }
    return chain.join();
  }, [summary, snapshot]);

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
      setDetails(null);
      setSnapshot(null);
      setMessage(null);
      enter(await appInfo());
    } catch (error) {
      fail(error);
    }
  };

  const createMap = async (map: BaseMap) => {
    await call('save_map', { map, create: true });
    await refresh();
    setSelected(map.id);
    setTab('edit');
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
  const running = snapshot?.devices.filter((device) => device.running).length ?? 0;
  const tabs: [Tab, string][] = [
    ['edit', t('맵', 'Map')],
    ['variants', t('변형', 'Variants')],
    ['devices', t(`기기 ${running}/${snapshot?.devices.length ?? 0}`, `Devices ${running}/${snapshot?.devices.length ?? 0}`)],
    ['compare', t('비교', 'Compare')],
    ['log', t('통신 로그', 'Traffic')],
  ];

  return (
    <ProtocolsProvider value={protocols}>
    <div className="flex h-screen flex-col">
      <header className="flex h-11 shrink-0 items-center gap-2 border-b px-3">
        <Button variant="ghost" size="sm" className="min-w-0 shrink" title={workspace} onClick={() => void openFolder(chooseWorkspace)}>
          <FolderOpenIcon />
          <span className="truncate">{workspace.split(/[\\/]/).filter(Boolean).at(-1)}</span>
        </Button>
        <div className="flex-1" />
        <Button variant="ghost" size="sm" onClick={() => setDialog('mcp')}>
          <PlugIcon />
          {t('AI 연결 (MCP)', 'Connect AI (MCP)')}
        </Button>
        <Button variant="ghost" size="icon-sm" aria-label={t('설정', 'Settings')} onClick={() => setDialog('settings')}>
          <SettingsIcon />
        </Button>
      </header>

      <div className="flex min-h-0 flex-1">
        <Sidebar
          snapshot={snapshot}
          selected={selected}
          dirty={dirty.split(',')}
          onSelect={(id) => {
            setSelected(id);
            if (tab === 'devices' || tab === 'log') setTab('edit');
          }}
          onNew={() => setDialog('new')}
          onImport={() => setDialog('import')}
          onDelete={removeMap}
        />
        <Tabs value={tab} onValueChange={(value) => setTab(value as Tab)} className="min-w-0 flex-1 gap-0">
          <div className="border-b px-3 py-1.5">
            <TabsList>
              {tabs.map(([value, label]) => (
                <TabsTrigger key={value} value={value} className="px-3">
                  {label}
                </TabsTrigger>
              ))}
            </TabsList>
          </div>
          <TabsContent value="edit" className="min-h-0">
            {current ? (
              <Editor
                key={current.map.id}
                details={current}
                draft={draft}
                devices={snapshot?.devices ?? []}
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
            ) : (
              <Empty title={snapshot?.maps.length ? '' : t('아직 맵이 없습니다', 'No maps yet')}>
                {snapshot?.maps.length === 0 && (
                  <div className="flex gap-2">
                    <Button onClick={() => setDialog('new')}>{t('새 맵', 'New map')}</Button>
                    <Button variant="outline" onClick={() => setDialog('import')}>
                      {t('CSV 가져오기', 'Import CSV')}
                    </Button>
                  </div>
                )}
              </Empty>
            )}
          </TabsContent>
          <TabsContent value="variants" keepMounted className="min-h-0 overflow-auto">
            {current ? (
              <Variants
                key={current.map.id}
                details={current}
                unsaved={!!draft && isDirty(draft)}
                devices={snapshot?.devices ?? []}
                fail={fail}
                onCreated={(withDevices) => {
                  void refresh();
                  setTab(withDevices ? 'devices' : 'variants');
                }}
              />
            ) : (
              <Empty title={t('왼쪽에서 맵을 고르세요', 'Choose a map on the left')} />
            )}
          </TabsContent>
          <TabsContent value="devices" className="min-h-0">
            <Devices snapshot={snapshot} defaultMap={selected} refresh={refresh} ask={setQuestion} fail={fail} />
          </TabsContent>
          <TabsContent value="compare" keepMounted className="min-h-0 overflow-auto">
            <Compare snapshot={snapshot} defaultReader={summary?.base ?? selected} refresh={refresh} fail={fail} />
          </TabsContent>
          <TabsContent value="log" className="min-h-0">
            <Log key={workspace} total={snapshot?.frames ?? 0} devices={snapshot?.devices ?? []} fail={fail} />
          </TabsContent>
        </Tabs>
      </div>

      <footer role="status" className={cn('flex min-h-7 shrink-0 items-center gap-3 border-t px-3 py-1 text-xs', message?.bad ? 'text-destructive' : 'text-muted-foreground')}>
        <span className="min-w-0 flex-1 break-words">{message?.text}</span>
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
          setTab('edit');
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
