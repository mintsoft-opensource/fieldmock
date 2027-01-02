'use client';

import { cn } from 'cn';
import { SettingsIcon, TriangleAlertIcon } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Assistant } from '@/components/Assistant';
import { Confirm, CopyButton, Empty, Note, type Question, Select, StateDot } from '@/components/common';
import { Clients, useOwnClients } from '@/components/Clients';
import { Devices } from '@/components/Devices';
import { Editor } from '@/components/Editor';
import { ImportDialog, NewMapDialog } from '@/components/dialogs';
import { MapSettings } from '@/components/MapSettings';
import { CliDialog } from '@/components/CliDialog';
import { HelpDialog } from '@/components/HelpDialog';
import { McpDialog } from '@/components/McpDialog';
import { SettingsDialog } from '@/components/SettingsDialog';
import { Sidebar } from '@/components/Sidebar';
import { StartHint, StartServer } from '@/components/StartServer';
import { Button } from '@/components/ui/button';
import { Variants } from '@/components/Variants';
import { type AiCli, aiClis, appInfo, call, chooseWorkspace, type Info, openSample } from '@/lib/api';
import { change, type Draft, isDirty, slug, startDraft } from '@/lib/edit';
import { isBroadcast, isStale, placeOf, protocolOf, revisionOf, rootOf, unitOf } from '@/lib/devices';
import { readDrafts, writeDrafts } from '@/lib/drafts';
import { explain } from '@/lib/messages';
import { usePoll } from '@/lib/poll';
import { usePreferences } from '@/lib/preferences';
import { keepRunning, readResume, readRunning } from '@/lib/settings';
import { type Protocol, ProtocolsProvider } from '@/lib/protocols';
import { type BaseMap, type Client, isVariant, type MapDetails, type Point, type Snapshot } from '@/lib/types';

type View = 'edit' | 'variants' | 'devices' | 'clients';
type Dialogs = 'new' | 'import' | 'map' | 'mcp' | 'clis' | 'settings' | 'help' | null;

export function App() {
  const { t, language } = usePreferences();
  const [info, setInfo] = useState<Info | null>(null);
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  /** 목록에서 고른 맵. 화면은 이 맵을 다 읽은 뒤에 한 번에 바꿔, 그사이 비어서 깜빡이지 않게 한다 */
  const [picked, setPicked] = useState<string | null>(null);
  const [details, setDetails] = useState<MapDetails | null>(null);
  const [drafts, setDrafts] = useState<Record<string, Draft>>({});
  const [view, setView] = useState<View>('edit');
  const [device, setDevice] = useState<string | null>(null);
  const [clients, setClients] = useState<{ id: string; list: Client[] } | null>(null);
  const [preferred, setPreferred] = useState<Record<string, string>>({});
  const [assistant, setAssistant] = useState(false);
  const openAssistant = useCallback(() => setAssistant(true), []);
  const [clis, setClis] = useState<AiCli[] | null>(null);
  const [dialog, setDialog] = useState<Dialogs>(null);
  const [message, setMessage] = useState<{ text: string; bad: boolean } | null>(null);
  const [fixing, setFixing] = useState(false);
  const endFixing = useCallback(() => setFixing(false), []);
  const repair = () => {
    setView('edit');
    setFixing(true);
  };
  const [question, setQuestion] = useState<Question | null>(null);
  const [protocols, setProtocols] = useState<Protocol[]>([]);
  const workspace = info?.workspace ?? null;
  const own = useOwnClients(workspace);

  useEffect(() => {
    document.documentElement.classList.toggle('mac', '__TAURI_INTERNALS__' in window && navigator.userAgent.includes('Mac'));
  }, []);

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

  // 켜 둔 서버를 폴더별로 기억한다. 지난번 것을 읽기 전에 덮어쓰지 않게 폴더를 연 뒤 한 번은 읽기만 한다
  const resumed = useRef<string | null>(null);
  // 폴더를 바꾸는 동안에는 새 폴더의 서버가 지금 폴더의 것으로 적히지 않게 한다
  const switching = useRef(false);
  const runningIds = snapshot?.devices.filter(({ running }) => running).map(({ config }) => config.id).join();
  useEffect(() => {
    if (!workspace || !snapshot || runningIds === undefined || switching.current) return;
    if (resumed.current === workspace) {
      keepRunning(workspace, runningIds ? runningIds.split(',') : []);
      return;
    }
    resumed.current = workspace;
    if (!readResume()) return;
    const last = readRunning(workspace);
    // 실행하지 못한 까닭은 서버 화면에 보인다
    void Promise.allSettled(snapshot.devices.filter(({ config, running }) => !running && last.includes(config.id)).map(({ config }) => call('start_device', { id: config.id }))).then(refresh);
  }, [workspace, !snapshot, runningIds, refresh]);

  const lookForClis = useCallback(async () => {
    try {
      setClis(await aiClis());
    } catch (error) {
      setClis([]);
      fail(error);
    }
  }, [fail]);
  // CLI 를 쓰려고 할 때 찾는다. 그사이 설치했을 수 있어 열 때마다 다시 본다
  useEffect(() => {
    if (assistant || dialog === 'clis') void lookForClis();
  }, [assistant, dialog, lookForClis]);

  const shown = details?.map.id;
  const selected = shown !== undefined && snapshot?.maps.some((map) => map.id === shown) ? shown : picked;
  const summary = snapshot?.maps.find((map) => map.id === selected) ?? null;
  const missing = !snapshot?.maps.some((map) => map.id === picked);
  useEffect(() => {
    if (!snapshot || !missing) return;
    const last = localStorage.getItem(`last:${workspace}`);
    setPicked((snapshot.maps.find((map) => map.id === last) ?? snapshot.maps[0])?.id ?? null);
  }, [snapshot, missing, workspace]);
  const pick = (id: string) => {
    setPicked(id);
    // 다른 맵을 고르면 기기도 그 맵을 따라간다
    setDevice(null);
    // 복제 화면은 맵의 메뉴로 연 동안만 보인다
    setView((view) => (view === 'variants' ? 'edit' : view));
    localStorage.setItem(`last:${workspace}`, id);
  };

  const revision = useMemo(() => revisionOf(snapshot?.maps ?? [], picked), [snapshot, picked]);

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
        if (ticket === latest.current) setDetails(null);
        fail(error);
      }
    },
    [fail],
  );
  useEffect(() => {
    if (picked && revision) void load(picked);
    else setDetails(null);
  }, [picked, revision, load]);

  const dirty = useMemo(() => (snapshot?.maps ?? []).map((map) => map.id).filter((id) => drafts[id] && isDirty(drafts[id])).join(), [drafts, snapshot]);
  const tellDirty = useCallback(() => call('set_dirty', { ids: dirty ? dirty.split(',') : [] }), [dirty]);
  useEffect(() => {
    if (workspace) void tellDirty().catch(() => {});
  }, [tellDirty, workspace]);
  // 엔진은 한동안 소식이 없으면 앱이 끝난 것으로 보고 편집 중 표시를 지운다
  usePoll(tellDirty, 5000, workspace !== null);

  // 맵 하나에 서버 하나를 쓴다. 파일에 여러 대가 적혀 있으면 골라 본다
  const servers = (snapshot?.devices ?? []).filter(({ config }) => config.map === selected);
  const server = servers.find(({ config }) => config.id === device) ?? servers.find(({ running }) => running) ?? servers[0];
  const serverId = server?.config.id;
  usePoll(
    async () => {
      if (serverId) setClients({ id: serverId, list: (await call<{ clients: Client[] }>('get_clients', { id: serverId })).clients });
    },
    1000,
    !!serverId,
  );
  const place = server ? placeOf(protocolOf(protocols, server.config), server.config) : '';
  const list = clients && clients.id === serverId ? clients.list : [];
  const connected = list.filter((client) => client.connected ?? true).length;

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
      say(saved.issues.length ? t('저장했습니다. 문제를 고치기 전에는 서버에 반영되지 않습니다', 'Saved. Devices keep the previous map until the problems are fixed') : t('저장했습니다', 'Saved'));
      await refresh();
    } catch (error) {
      fail(error);
    }
  };

  const openFolder = async (open: () => Promise<string | null>) => {
    switching.current = true;
    try {
      if (!(await open())) return;
      setPicked(null);
      setDevice(null);
      setDetails(null);
      setSnapshot(null);
      setMessage(null);
      enter(await appInfo());
    } catch (error) {
      fail(error);
    } finally {
      switching.current = false;
    }
  };

  /** 저장된 맵에서 항목 하나의 쓰기만 허용한다. 저장하지 않은 변경은 초안에 그대로 둔다 */
  const allowWrites = async (device: string, name: string) => {
    let { map, rev } = await call<MapDetails>('get_map', { id: devices.find(({ config }) => config.id === device)?.config.map });
    // 변형은 기준 맵의 항목을 그대로 쓴다
    while (isVariant(map)) ({ map, rev } = await call<MapDetails>('get_map', { id: map.base }));
    const allowed = (map: BaseMap): BaseMap => ({ ...map, points: map.points.map((point) => (point.name === name ? { ...point, access: 'rw' } : point)) });
    const next = allowed(map);
    const saved = await call<MapDetails>('save_map', { map: next, expectedRev: rev });
    setDrafts((drafts) => {
      const draft = drafts[next.id];
      if (!draft || !saved.rev) return drafts;
      // 다른 곳에서 파일이 바뀐 초안이면 충돌을 그대로 남겨야 저장할 때 그 변경을 덮어쓰지 않는다
      const kept = draft.rev === rev ? { saved: next, rev: saved.rev } : {};
      return { ...drafts, [next.id]: { ...draft, map: allowed(draft.map), ...kept } };
    });
    await refresh();
  };

  const createMap = async (map: BaseMap, protocol?: string) => {
    await call('save_map', { map, create: true });
    await refresh();
    if (protocol) setPreferred((preferred) => ({ ...preferred, [map.id]: protocol }));
    pick(map.id);
    setView('edit');
    setDialog(null);
  };

  /** 화면에 보이는 그대로 새 맵을 만든다. 복제한 맵은 기준 맵을 따라가지 않고 따로 고친다 */
  const duplicate = async (source: string) => {
    if (!snapshot) return;
    try {
      const edited = drafts[source];
      const from = edited && isDirty(edited) ? edited.map : (await call<MapDetails>('get_map', { id: source })).resolved;
      if (!from) return;
      const plain = from.name.replace(/ \(\d+\)$/, '');
      let number = 2;
      while (snapshot.maps.some((map) => map.name === `${plain} (${number})`)) number++;
      const id = slug(plain === from.name ? source : source.replace(/-\d+$/, ''), (id) => [...snapshot.maps, ...snapshot.brokenMaps].some((map) => map.id === id));
      const name = `${plain} (${number})`;
      await createMap({ ...from, id, name }, preferred[rootOf(snapshot.maps, source)]);
      say(t('{0} 을(를) 만들었습니다', 'Created {0}', [name]));
    } catch (error) {
      fail(error);
    }
  };

  /** 엔진은 쓰이는 맵을 지우지 않으므로, 이 맵의 서버를 먼저 지우고 따라가던 복제본은 지금 내용으로 떼어 낸다 */
  const removeMap = (id: string) => {
    const servers = (snapshot?.devices ?? []).filter(({ config }) => config.map === id);
    const copies = (snapshot?.maps ?? []).filter(({ base }) => base === id);
    setQuestion({
      title: t('맵을 삭제할까요?', 'Delete this map?'),
      body: [
        t('maps/{0}.yaml 파일을 지웁니다. 되돌릴 수 없습니다.', 'This removes maps/{0}.yaml and cannot be undone.', [id]),
        servers.length && t('이 맵의 서버도 함께 지웁니다: {0}.', 'Its server is deleted too: {0}.', [servers.map(({ config }) => config.name).join(', ')]),
        copies.length && t('이 맵을 따라가던 복제본은 지금 내용 그대로 독립 맵이 됩니다: {0}.', 'Copies that follow this map become maps of their own with their current content: {0}.', [copies.map(({ name }) => name).join(', ')]),
      ]
        .filter(Boolean)
        .join(' '),
      action: t('삭제', 'Delete'),
      run: async () => {
        try {
          for (const copy of copies) {
            const { resolved, rev, error } = await call<MapDetails>('get_map', { id: copy.id });
            if (!resolved) throw new Error(error ?? copy.name);
            await call('save_map', { map: resolved, expectedRev: rev });
          }
          for (const { config } of servers) await call('delete_device', { id: config.id });
          await call('delete_map', { id });
          setDrafts(({ [id]: _, ...rest }) => rest);
        } catch (error) {
          fail(error);
        }
        await refresh();
      },
    });
  };

  if (!info) return <Empty title={message?.text ?? ''} />;
  if (!workspace)
    return (
      <div className="relative h-screen">
      <div data-tauri-drag-region className="absolute inset-x-0 top-0 h-12" />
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
      </div>
    );

  const stale = draft && summary && isDirty(draft) && draft.rev !== summary.rev;
  const maps = snapshot?.maps ?? [];
  const devices = snapshot?.devices ?? [];
  const root = selected && rootOf(maps, selected);
  const family = devices.filter((device) => rootOf(maps, device.config.map) === root);
  const outdated = family.filter(isStale).length;
  const base = summary?.base ? maps.find((map) => map.id === summary.base) : null;
  const views: [View, string][] = [
    ['edit', t('맵', 'Map')],
    ['devices', server?.running ? t('서버 (실행 중)', 'Server (running)') : t('서버 (정지됨)', 'Server (stopped)')],
    ['clients', server && isBroadcast(server.config) ? t('클라이언트', 'Clients') : t('클라이언트 ({0})', 'Clients ({0})', [connected])],
    // 맵의 오른쪽 클릭 메뉴로 열었을 때만 보인다
    ...(view === 'variants' ? [['variants', t('바꿔서 복제', 'Duplicate with changes')] as [View, string]] : []),
  ];
  const openDevice = (id: string) => {
    const map = devices.find((device) => device.config.id === id)?.config.map;
    if (map && map !== picked) pick(map);
    setDevice(id);
    setView('devices');
  };
  const serving = !!server && (view === 'devices' || view === 'clients');

  return (
    <ProtocolsProvider value={protocols}>
    <div className="flex h-screen flex-col">
      <div className="flex min-h-0 flex-1">
        <Sidebar snapshot={snapshot} selected={picked} dirty={dirty.split(',')} onSelect={pick} onNew={() => setDialog('new')} onImport={() => setDialog('import')} onDelete={removeMap} onDuplicate={(id) => void duplicate(id)} onVariants={(id) => { pick(id); setView('variants'); }} workspace={workspace} onFolder={() => void openFolder(chooseWorkspace)} assistant={assistant} onAssistant={() => setAssistant(!assistant)} onMcp={() => setDialog('mcp')} onSettings={() => setDialog('settings')} onHelp={() => setDialog('help')} />
        <main className="relative flex min-w-0 flex-1 flex-col overflow-hidden">
          {summary && (
            <header className="@container flex shrink-0 flex-col">
              <div data-tauri-drag-region className="flex min-h-14 flex-wrap items-center gap-x-3 gap-y-1.5 px-4 py-3 rtl:mac:pt-9">
                <h1 className="min-w-0 truncate text-[20px] leading-7 font-semibold tracking-[-0.022em]">{summary.name}</h1>
                {summary.base && (
                  <span className="text-xs text-muted-foreground">
                    {t('기준 맵:', 'Based on')}{' '}
                    <button className="rounded-sm font-medium text-foreground underline decoration-input underline-offset-2 outline-none hover:decoration-foreground focus-visible:ring-2 focus-visible:ring-ring" onClick={() => pick(summary.base!)}>
                      {base?.name ?? summary.base}
                    </button>
                  </span>
                )}
                {summary.issues > 0 && (
                  <button className="flex items-center gap-1 rounded-sm text-xs font-medium text-destructive outline-none hover:underline focus-visible:ring-2 focus-visible:ring-ring" onClick={repair}>
                    <TriangleAlertIcon className="size-3" aria-hidden />
                    {t('문제 {0}개', '{0} problem(s)', [summary.issues])}
                  </button>
                )}
                {outdated > 0 && (
                  <button className="flex items-center gap-1 rounded-sm text-start text-xs font-medium text-warning outline-none hover:underline focus-visible:ring-2 focus-visible:ring-ring" onClick={() => openDevice(family.find(isStale)!.config.id)}>
                    <TriangleAlertIcon className="size-3" aria-hidden />
                    {t('서버 {0}대는 이전 맵으로 실행 중', '{0} device(s) still run the previous map', [outdated])}
                  </button>
                )}
                {view === 'edit' && summary.description && (
                  <button className="min-w-0 flex-1 basis-0 truncate rounded-sm text-start text-xs text-muted-foreground outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring" title={summary.description} onClick={() => setDialog('map')}>
                    {summary.description}
                  </button>
                )}
                {serving && server && (
                  <div className="order-last flex min-w-0 basis-full items-center gap-x-3 text-[13px] @4xl:order-none @4xl:ms-auto @4xl:basis-auto">
                    {servers.length > 1 ? (
                      <Select className="w-44 [&_select]:h-8" aria-label={t('서버', 'Devices')} value={server.config.id} onChange={setDevice} options={servers.map(({ config }) => ({ value: config.id, label: config.name }))} />
                    ) : (
                      <span className="min-w-0 truncate font-medium">{server.config.name}</span>
                    )}
                    <span className="flex min-w-0 items-center gap-1">
                      <span className="digits min-w-0 truncate font-semibold select-text">{place}</span>
                      {place && !place.startsWith('→') && <CopyButton text={place} />}
                    </span>
                    <span className="shrink-0 text-muted-foreground empty:hidden">{unitOf(protocolOf(protocols, server.config), server.config, language)}</span>
                  </div>
                )}
                <div className={cn('ms-auto flex max-w-full shrink-0 flex-wrap items-center justify-end gap-2', serving && '@4xl:ms-2')}>
                  <nav className="flex h-9 items-center rounded-[10px] border border-input bg-foreground/4 p-0.5 dark:bg-black/30" aria-label={t('화면', 'Views')}>
                    {views.map(([value, label]) => (
                      <button
                        key={value}
                        aria-current={view === value ? 'page' : undefined}
                        className={cn(
                          'flex h-full items-center gap-2 rounded-lg px-3 text-[13px] font-medium whitespace-nowrap outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring',
                          view === value ? 'bg-background text-foreground shadow-raise dark:bg-foreground/10' : 'text-muted-foreground',
                        )}
                        onClick={() => setView(value)}
                      >
                        {value === 'devices' && <StateDot on={!!server?.running} />}
                        {label}
                      </button>
                    ))}
                  </nav>
                  <Button variant="outline" onClick={() => setDialog('map')}>
                    <SettingsIcon />
                    {t('맵 설정', 'Map settings')}
                  </Button>
                </div>
              </div>
            </header>
          )}
          <div className="min-h-0 flex-1 px-4">
            {!current ? (
              <Empty title={snapshot?.maps.length === 0 ? t('첫 맵을 만들어 보세요', 'Create your first map') : ''}>
                {snapshot?.maps.length === 0 && (
                  <>
                    <p>{t('맵에는 기기가 가진 주소와 값을 적습니다. 직접 만들거나 규격서의 표를 엑셀이나 CSV 로 가져올 수 있습니다.', 'A map lists the addresses and values of a device. Write one yourself or import the table of a datasheet from Excel or CSV.')}</p>
                    <div className="flex gap-2">
                      <Button onClick={() => setDialog('new')}>{t('새 맵', 'New map')}</Button>
                      <Button variant="outline" onClick={() => setDialog('import')}>
                        {t('파일에서 가져오기', 'Import from a file')}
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
                onDuplicate={() => void duplicate(current.map.id)}
                onSave={(force) => void save(force && summary ? summary.rev : (draft?.rev ?? ''))}
                onRevert={() => {
                  setDrafts(({ [current.map.id]: _, ...rest }) => rest);
                  void load(current.map.id);
                }}
                fixing={fixing}
                onFixing={endFixing}
                onMapSettings={() => setDialog('map')}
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
              />
            ) : (
              view === 'devices' && (
                <Devices
                  snapshot={snapshot}
                  server={server}
                  map={summary}
                  wanted={root ? preferred[root] : undefined}
                  refresh={refresh}
                  ask={setQuestion}
                  fail={fail}
                  onSelect={setDevice}
                  onFix={repair}
                  who={own.who}
                  total={snapshot?.frames ?? 0}
                />
              )
            )}
            {/* 다른 화면을 다녀와도 보낸 명령과 응답이 남는다 */}
            {current && <Clients key={workspace} own={own} server={server} devices={devices} clients={list} shown={view === 'clients'} total={snapshot?.frames ?? 0} start={summary && snapshot && <><StartHint map={summary} onFix={repair} /><StartServer key={summary.id} map={summary} snapshot={snapshot} protocols={protocols} wanted={root ? preferred[root] : undefined} refresh={refresh} fail={fail} onSetup={() => setView('devices')} /></>} onAllow={allowWrites} />}
          </div>
          <div className="h-4 shrink-0" />
          {/* 알릴 것이 있을 때만 떠서 화면이 밀리지 않는다 */}
          <div role="status" className="pointer-events-none absolute inset-x-4 bottom-4 z-30 flex justify-center">
            {message && (
              <div className={cn('pointer-events-auto flex max-w-2xl min-w-0 items-center gap-3 rounded-xl border bg-popover px-4 py-2.5 text-[13px] shadow-float', message.bad && 'font-medium text-destructive')}>
                <span className="min-w-0 break-words">{message.text}</span>
                {message.bad && (
                  <button className="shrink-0 underline" onClick={() => setMessage(null)}>
                    {t('닫기', 'Dismiss')}
                  </button>
                )}
              </div>
            )}
          </div>
        </main>
        {/* 닫아도 하던 일과 대화가 남는다 */}
        <Assistant key={workspace} open={assistant} map={summary} clis={clis} onOpen={openAssistant} onClose={() => setAssistant(false)} onClis={() => setDialog('clis')} refresh={refresh} />
      </div>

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
      {dialog === 'map' && summary && (
        <MapSettings
          key={summary.id}
          summary={summary}
          map={draft?.map ?? current?.resolved ?? null}
          editable={!!draft}
          dirty={!!draft && isDirty(draft)}
          blocked={!!stale}
          onChange={(fields) => setDrafts((drafts) => (drafts[summary.id] ? { ...drafts, [summary.id]: change(drafts[summary.id]!, { ...drafts[summary.id]!.map, ...fields }) } : drafts))}
          onSave={() => {
            setDialog(null);
            void save(draft!.rev);
          }}
          onDuplicate={() => {
            setDialog(null);
            void duplicate(summary.id);
          }}
          onDelete={() => {
            setDialog(null);
            removeMap(summary.id);
          }}
          onClose={() => setDialog(null)}
        />
      )}
      {dialog === 'clis' && <CliDialog clis={clis ?? []} onLook={lookForClis} onMcp={() => setDialog('mcp')} onClose={() => setDialog(null)} />}
      {dialog === 'help' && <HelpDialog onClose={() => setDialog(null)} />}
      {dialog === 'mcp' && <McpDialog onClose={() => setDialog(null)} info={info} />}
      {dialog === 'settings' && (
        <SettingsDialog
          info={info}
          onClose={() => setDialog(null)}
          onFolder={() => {
            setDialog(null);
            void openFolder(chooseWorkspace);
          }}
          onClis={() => setDialog('clis')}
          fail={fail}
        />
      )}
      <Confirm question={question} onClose={() => setQuestion(null)} />
    </div>
    </ProtocolsProvider>
  );
}
