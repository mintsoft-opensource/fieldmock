'use client';

import { cn } from 'cn';
import { MonitorSmartphoneIcon, PlusIcon, RefreshCwIcon, SendIcon, Trash2Icon } from 'lucide-react';
import { type ReactNode, useEffect, useState } from 'react';
import { Chat } from '@/components/Chat';
import { Empty } from '@/components/common';
import { SerialPort } from '@/components/SerialPort';
import { FrameRows, ofServer, useFrames } from '@/components/Log';
import { Simulator } from '@/components/Simulator';
import { Button } from '@/components/ui/button';
import { isBroadcast, placeOf, protocolOf } from '@/lib/devices';
import { usePreferences } from '@/lib/preferences';
import { DEFAULT_PROTOCOL, TALKS, transportOf, useProtocols } from '@/lib/protocols';
import type { Client, Device } from '@/lib/types';

/** 목록에서 고른 것. 다른 프로그램이면 그 주소다 */
const APP = 'app';

const time = (at: number) => new Date(at).toLocaleTimeString('en-GB');

/** 이 앱이 연 클라이언트들. 서버의 요청 로그에서도 이름으로 보이게 화면 밖에 둔다. */
export function useOwnClients(workspace: string | null) {
  const { t } = usePreferences();
  const [simulators, setSimulators] = useState<{ key: string; device: string; number: number }[]>([]);
  /** 직렬 포트로 띄운 서버에 접속할 때 이쪽에서 쓸 포트 */
  const [ports, setPorts] = useState<Record<string, string>>({});
  /** 이 앱이 연 접속의 주소와 그것을 연 쪽 */
  const [links, setLinks] = useState<Record<string, string[]>>({});
  useEffect(() => {
    setSimulators([]);
    setLinks({});
    setPorts({});
  }, [workspace]);
  const nameOf = (number: number) => t('시뮬레이터 {0}', 'Simulator {0}', [number]);
  const who = (peer: string) => {
    const names = (links[peer] ?? []).flatMap((owner) => (owner === APP ? t('명령 보내기', 'Send commands') : simulators.filter(({ key }) => key === owner).map(({ number }) => nameOf(number))));
    return names.join(', ') || peer;
  };
  /** `shared` 는 주기 전송을 받는 UDP 포트. 이 앱의 클라이언트들이 하나를 나눠 쓴다 */
  const link = (owner: string, shared?: unknown) => (from: string) => setLinks((links) => (links[from]?.includes(owner) ? links : { ...links, [from]: [...(from === shared ? (links[from] ?? []) : []), owner] }));
  return { simulators, setSimulators, ports, setPorts, links, link, nameOf, who };
}

/** 서버에 접속한 클라이언트와 클라이언트마다 오간 통신. 이 앱도 클라이언트가 되어 명령을 보내고, 시뮬레이터는 수집기처럼 되풀이해 읽는다. */
export function Clients({ own: { simulators, setSimulators, ports, setPorts, links, link, nameOf, who }, server, devices, clients, shown, total, start, onAllow }: { own: ReturnType<typeof useOwnClients>; server: Device | undefined; devices: Device[]; clients: Client[]; shown: boolean; /** 엔진이 센 요청 수 */ total: number; /** 서버가 없을 때 보일 안내와 실행 버튼 */ start: ReactNode; onAllow: (device: string, point: string) => Promise<void> }) {
  const { t } = usePreferences();
  const protocols = useProtocols();
  const id = server?.config.id;
  const talks = !!server && TALKS.includes(server.config.protocol ?? DEFAULT_PROTOCOL);
  const isSerial = (device: Device | undefined) => !!device && transportOf(protocolOf(protocols, device.config), device.config.options) === 'serial';
  const serial = isSerial(server);
  /** 접속할 준비가 된 기기의 직렬 포트. TCP 면 null, 아직 고르지 않았으면 undefined */
  const portOf = (id: string) => (isSerial(devices.find(({ config }) => config.id === id)) ? ports[id] || undefined : null);
  /** 사용자 정의 프레임은 설정에서 허용해야 쓸 수 있고, 쓸 때는 프레임을 통째로 보낸다 */
  const noteOf = (id: string) => {
    const config = devices.find(({ config }) => config.id === id)?.config;
    if (!config?.protocol?.startsWith('custom-')) return null;
    return config.options?.writes
      ? t('쓰면 모든 항목이 든 프레임을 통째로 보내므로, 나머지 항목도 지금 값으로 고정됩니다', 'A write sends the whole frame, so the other writable points are held at their current values too')
      : t('‘쓰기 받기’가 꺼져 있어 읽기만 됩니다. 서버 설정에서 켜세요', 'Read-only because “Accept writes” is off. Turn it on in the server settings');
  };
  const configOf = (id: string) => devices.find(({ config }) => config.id === id)?.config;
  /** 기기가 먼저 접속해 가는 주소 */
  const targetOf = (id: string) => {
    const config = configOf(id);
    const protocol = config && protocolOf(protocols, config);
    return config && transportOf(protocol, config.options) === 'client' ? placeOf(protocol, config).replace('→ ', '') : null;
  };
  /** 클라이언트들이 함께 쓰는 이쪽 주소. 기기가 보내거나 접속해 오는 곳이다 */
  const sharedOf = (id: string) => targetOf(id) ?? configOf(id)?.options?.pushTo;
  const broadcast = !!server && isBroadcast(server.config);
  const waiting = !!id && portOf(id) === undefined;
  const [picked, setPicked] = useState(APP);
  // 다른 맵을 보고 와도 주고받은 내용이 남는다
  const [chats, setChats] = useState<string[]>([]);
  useEffect(() => setPicked(APP), [id]);
  // 서버를 지우면 시뮬레이터도 없앤다
  useEffect(() => setSimulators((list) => (list.every(({ device }) => devices.some(({ config }) => config.id === device)) ? list : list.filter(({ device }) => devices.some(({ config }) => config.id === device)))), [devices]);
  useEffect(() => {
    if (shown && talks && id) setChats((chats) => (chats.includes(id) ? chats : [...chats, id]));
  }, [shown, talks, id]);

  /** UDP 와 직렬 포트에는 접속이라는 상태가 없다 */
  const linked = (owner: string) => (serial || broadcast || ownedBy(owner).some(({ connected }) => connected === null) ? null : ownedBy(owner).some(({ connected }) => connected));
  const ownedBy = (owner: string) => clients.filter(({ peer }) => links[peer]?.includes(owner));
  const others = clients.filter(({ peer }) => !links[peer]);
  const here = simulators.filter(({ device }) => device === id);
  const current = others.find(({ peer }) => peer === picked);
  const simulator = here.find(({ key }) => key === picked);
  const chatting = talks && !current && !simulator;
  // 명령을 보낼 수 없는 프로토콜은 접속한 클라이언트를 바로 보인다. 목록 순서가 바뀌어도 고른 것은 그대로다
  const first = !talks && !current ? others[0]?.peer : undefined;
  useEffect(() => {
    if (first) setPicked(first);
  }, [first]);
  const add = () => {
    if (!id) return;
    const number = Math.max(0, ...here.map(({ number }) => number)) + 1;
    const key = `simulator:${crypto.randomUUID()}`;
    setSimulators((list) => [...list, { key, device: id, number }]);
    setPicked(key);
  };
  const frames = useFrames(total, shown && !!current);
  const place = server ? placeOf(protocolOf(protocols, server.config), server.config) : '';

  const state = (connected: boolean | null) =>
    connected === null ? null : (
      <span className={cn('flex shrink-0 items-center gap-1.5 text-xs font-medium', connected ? 'text-success' : 'text-muted-foreground')}>
        <span className={cn('size-1.5 rounded-full', connected ? 'led' : 'border border-current')} aria-hidden />
        {connected ? t('접속 중', 'Connected') : t('끊김', 'Disconnected')}
      </span>
    );
  const row = (key: string, name: string, Icon: typeof SendIcon, connected: boolean | null, detail: string, active: boolean, choose: () => void, remove?: () => void) => (
    <li key={key} className="relative">
      <button aria-current={active} className={cn('flex min-h-[52px] w-full items-center gap-2.5 rounded-lg px-2 py-2 text-start outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset', remove && 'pe-10', active ? 'chosen' : 'hover:bg-foreground/4')} onClick={choose}>
        <Icon className={cn('size-4 shrink-0', active ? 'text-primary' : 'text-muted-foreground')} aria-hidden />
        <span className="flex min-w-0 flex-1 flex-col gap-0.5">
          <span className="digits truncate text-[13px] font-medium" title={name}>
            {name}
          </span>
          <span className="flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-muted-foreground">
            <span className="me-auto max-w-full truncate empty:hidden">{detail}</span>
            {state(connected)}
          </span>
        </span>
      </button>
      {remove && (
        <Button size="icon-sm" variant="ghost" className="absolute end-1 top-1/2 -translate-y-1/2 text-muted-foreground hover:text-destructive" aria-label={t('{0} 삭제', 'Delete {0}', [name])} title={t('{0} 삭제', 'Delete {0}', [name])} onClick={remove}>
          <Trash2Icon />
        </Button>
      )}
    </li>
  );
  const detailOf = (owner: string) => (serial ? (ports[id!] ?? '') : broadcast ? t('토픽 구독', 'Subscribes to topics') : requests(ownedBy(owner)));
  const requests = (list: Client[]) => t('요청 {0}회', '{0} request(s)', [list.reduce((sum, client) => sum + client.requests, 0)]);

  const title = current ? current.peer : simulator ? nameOf(simulator.number) : talks ? t('명령 보내기', 'Send commands') : t('접속한 클라이언트가 없습니다', 'No clients yet');
  const hint = server?.running ? broadcast ? t('이 서버는 {0} 로 토픽을 발행합니다. 구독하는 다른 프로그램은 여기에 보이지 않습니다.', 'This device publishes its topics to {0}. Other programs that subscribe do not appear here.', [place]) : targetOf(id!) ? t('이 서버는 {0} 로 먼저 접속합니다. 그 주소를 연 프로그램이 여기에 보입니다.', 'This device connects to {0} itself. The program that opened that address appears here.', [targetOf(id!)]) : t('다른 프로그램이 {0} 에 접속하면 여기에 보입니다.', 'Another program that connects to {0} appears here.', [place]) : t('서버가 멈춰 있어 접속할 수 없습니다.', 'The server is stopped, so nothing can connect.');

  return (
    <div className={cn('flex h-full gap-3', !shown && 'hidden')}>
      {!server ? (
        <div className="min-w-0 flex-1">
        <Empty title={t('아직 서버가 없습니다', 'No devices yet')}>
          {start}
        </Empty>
        </div>
      ) : (
        <section className="panel flex w-56 shrink-0 flex-col min-[1100px]:w-72" aria-label={t('클라이언트 목록', 'Client list')}>
          <h2 className="flex h-12 shrink-0 items-center border-b px-4 text-[13px] font-semibold">{t('클라이언트 목록', 'Client list')}</h2>
          <div className="shrink-0 px-2 pt-2">
            <Button size="sm" variant="outline" className="w-full" disabled={!talks} title={t('서버에 접속해 모든 항목을 되풀이해 읽는 클라이언트를 만듭니다', 'Creates a client that connects to the server and keeps reading every item')} onClick={add}>
              <PlusIcon />
              {t('시뮬레이터 추가', 'Add simulator')}
            </Button>
            {!talks && <p className="px-2 pt-2 text-xs leading-[18px] text-muted-foreground">{t('{0} 서버에는 아직 앱에서 접속할 수 없습니다. 다른 프로그램으로 접속하세요.', 'This app cannot connect to {0} servers yet. Connect with another program.', [protocolOf(protocols, server.config)?.name ?? ''])}</p>}
          </div>
          <ul className="min-h-0 flex-1 space-y-0.5 overflow-auto p-2">
            {talks && row(APP, t('명령 보내기', 'Send commands'), SendIcon, linked(APP), detailOf(APP), chatting, () => setPicked(APP))}
            {here.map(({ key, number }) => row(key, nameOf(number), RefreshCwIcon, linked(key), detailOf(key), key === picked, () => setPicked(key), () => setSimulators((list) => list.filter((other) => other.key !== key))))}
            {others.map((client) => row(client.peer, client.peer, MonitorSmartphoneIcon, client.connected, [requests([client]), client.last && time(client.last)].filter(Boolean).join(' · '), client === current, () => setPicked(client.peer)))}
          </ul>
          {(talks || others.length > 0) && <p className="flex min-h-[60px] shrink-0 items-center border-t px-4 py-2.5 text-xs leading-[18px] text-muted-foreground">{hint}</p>}
        </section>
      )}
      <section className={cn('panel flex min-w-0 flex-1 flex-col', !server && 'hidden')} aria-label={title}>
        <h2 className={cn('flex h-12 shrink-0 items-center gap-3 border-b px-4 text-[13px] font-semibold', !talks && !current && 'hidden')}>
          <span className="digits min-w-0 truncate">{title}</span>
          {current && state(current.connected)}
          {serial && (chatting || simulator) && <SerialPort key={id} className="ms-auto w-72 max-w-[60%] font-normal [&_select]:h-8" label={t('접속할 직렬 포트', 'Port to connect through')} value={ports[id!] ?? ''} onChange={(port) => setPorts((ports) => ({ ...ports, [id!]: port }))} />}
        </h2>
        {current && <FrameRows frames={frames.list.filter((frame) => frame.peer === current.peer && ofServer(frame, server!))} who={who} />}
        <div className={cn('relative min-h-0 flex-1', current && 'hidden')}>
          {!talks && (
            <Empty title={title}>
              <p>{hint}</p>
            </Empty>
          )}
          {talks && waiting && (
            <Empty title={t('포트 고르기', 'Choose a port')}>
              <p>{t('서버의 {0} 포트와 케이블로 이어진 이 컴퓨터의 다른 포트를 고르세요. 서버를 정지하고 {0} 을(를) 고르면 거기에 연결된 실제 기기를 읽습니다.', 'Choose another port of this computer, wired to the server port {0}. Or stop the server and choose {0} to read the real device connected to it.', [place])}</p>
            </Empty>
          )}
          {chats.filter((device) => portOf(device) !== undefined).map((device) => (
            <Chat key={device} device={device} port={portOf(device)!} note={noteOf(device)} shown={shown && chatting && device === id} onAllow={onAllow} onLink={portOf(device) ? () => {} : link(APP, sharedOf(device))} />
          ))}
          {simulators.filter(({ device }) => portOf(device) !== undefined).map(({ key, device }) => (
            <Simulator key={key} device={device} port={portOf(device)!} shown={shown && key === simulator?.key} onLink={portOf(device) ? () => {} : link(key, sharedOf(device))} />
          ))}
        </div>
      </section>
    </div>
  );
}
