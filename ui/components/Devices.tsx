'use client';

import { cn } from 'cn';
import { CableIcon, LockIcon, PlayIcon, SquareIcon, Trash2Icon } from 'lucide-react';
import { memo, useCallback, useEffect, useState } from 'react';
import { DeviceState, Empty, Note, type Question } from '@/components/common';
import { ConnectDialog } from '@/components/ConnectDialog';
import { DeviceForm } from '@/components/DeviceForm';
import { FaultButton } from '@/components/FaultButton';
import { LiveValue } from '@/components/Inspector';
import { Log } from '@/components/Log';
import { StartHint, StartServer } from '@/components/StartServer';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Switch } from '@/components/ui/switch';
import { formatAddress } from '@/lib/address';
import { call } from '@/lib/api';
import { isStale, newDevice, protocolOf, revisionOf } from '@/lib/devices';
import { explain } from '@/lib/messages';
import { usePoll } from '@/lib/poll';
import { usePreferences } from '@/lib/preferences';
import { useProtocols } from '@/lib/protocols';
import type { BaseMap, Device, DeviceConfig, MapDetails, MapSummary, PointView, Snapshot } from '@/lib/types';

/** 맵 하나를 여는 서버. 왼쪽은 상태와 현재값, 오른쪽은 받은 요청이다 */
export function Devices({ snapshot, server, map, wanted, refresh, ask, fail, onSelect, onFix, who, total }: {
  snapshot: Snapshot | null;
  server: Device | undefined;
  map: MapSummary | null;
  /** 이 맵을 만들 때 고른 프로토콜 */
  wanted: string | undefined;
  refresh: () => Promise<void>;
  ask: (question: Question) => void;
  fail: (error: unknown) => void;
  onSelect: (id: string) => void;
  /** 맵의 문제를 고치러 간다 */
  onFix: () => void;
  /** 주소로 클라이언트 이름을 찾는다 */
  who: (peer: string) => string;
  /** 엔진이 센 요청 수 */
  total: number;
}) {
  const { t } = usePreferences();
  const protocols = useProtocols();
  const [form, setForm] = useState<{ device: DeviceConfig; create: boolean } | null>(null);
  const setup = () => map && snapshot && setForm({ create: true, device: newDevice(snapshot, protocols, map, wanted) });

  return (
    <div className="@container flex h-full flex-col">
      {snapshot?.devicesError && (
        <div className="p-3">
          <Note tone="error">workspace.yaml: {snapshot.devicesError}</Note>
        </div>
      )}
      {!server ? (
        <Empty title={t('아직 서버가 없습니다', 'No devices yet')}>
          <StartHint map={map} onFix={onFix} />
          {map && snapshot && (
            <div className="flex gap-2">
              <StartServer key={map.id} map={map} snapshot={snapshot} protocols={protocols} wanted={wanted} refresh={refresh} fail={fail} onSetup={setup} />
              <Button variant="outline" onClick={setup}>
                {t('접속 설정 정하기', 'Choose the connection settings')}
              </Button>
            </div>
          )}
        </Empty>
      ) : (
        <div className="flex min-h-0 flex-1 flex-col gap-3 @3xl:flex-row">
          <Details
            key={server.config.id}
            device={server}
            map={snapshot?.maps.find((other) => other.id === server.config.map)}
            rev={revisionOf(snapshot?.maps ?? [], server.config.map)}
            refresh={refresh}
            fail={fail}
            onEdit={() => setForm({ create: false, device: server.config })}
            onDelete={() =>
              ask({
                title: t('{0} 을(를) 삭제할까요?', 'Delete {0}?', [server.config.name]),
                body: t('서버만 지웁니다. 맵은 남습니다.', 'Only the device is removed. The map stays.'),
                action: t('삭제', 'Delete'),
                run: () => void call('delete_device', { id: server.config.id }).catch(fail).then(refresh),
              })
            }
          />
          <section className="panel flex min-h-0 min-w-0 flex-1 flex-col @3xl:flex-3" aria-label={t('요청 로그', 'Request log')}>
            <Log key={server.config.id} title={t('요청 로그', 'Request log')} who={who} server={server} total={total} fail={fail} />
          </section>
        </div>
      )}
      {form && (
        <DeviceForm
          initial={form.device}
          create={form.create}
          snapshot={snapshot}
          onClose={() => setForm(null)}
          onSaved={({ id }) => {
            setForm(null);
            onSelect(id);
            void refresh();
          }}
        />
      )}
    </div>
  );
}

function Details({ device, map, rev, refresh, fail, onEdit, onDelete }: { device: Device; map: MapSummary | undefined; /** 기준 맵까지 이은 버전 */ rev: string; refresh: () => Promise<void>; fail: (error: unknown) => void; onEdit: () => void; onDelete: () => void }) {
  const { t, language } = usePreferences();
  const { config } = device;
  const protocol = protocolOf(useProtocols(), config);
  const [points, setPoints] = useState<PointView[]>([]);
  const [resolved, setResolved] = useState<BaseMap | null>(null);
  const [connecting, setConnecting] = useState(false);
  // 이전 맵으로 실행 중이면 저장된 맵의 주소는 이 값의 주소가 아니다
  const addresses: Record<string, string> = isStale(device) || !resolved ? {} : Object.fromEntries(resolved.points.map((point) => [point.name, point.at ?? formatAddress(point.area, point.address, resolved.notation)]));
  const [open, setOpen] = useState<string | null>(null);
  const [search, setSearch] = useState('');
  const [busy, setBusy] = useState(false);
  usePoll(async () => setPoints((await call<{ points: PointView[] }>('read_points', { id: config.id })).points), 500, device.running);

  useEffect(() => {
    let current = true;
    call<MapDetails>('get_map', { id: config.map }).then(
      ({ resolved }) => current && resolved && setResolved(resolved),
      () => {},
    );
    return () => {
      current = false;
    };
  }, [config.map, rev]);
  const toggle = useCallback((name: string) => setOpen((open) => (open === name ? null : name)), []);
  const act = async (method: string) => {
    setBusy(true);
    await call(method, { id: config.id }).catch(() => {});
    await refresh();
    setBusy(false);
  };
  const wanted = search.trim().toLowerCase();
  const shown = wanted ? points.filter((point) => `${point.name} ${addresses[point.name] ?? ''}`.toLowerCase().includes(wanted)) : points;

  return (
    <section className="panel flex min-h-0 min-w-0 flex-1 flex-col @3xl:flex-2" aria-label={config.name}>
      <header className="flex shrink-0 flex-col">
        <div className="flex min-h-12 flex-wrap items-center gap-x-3 gap-y-1 border-b px-4 py-1.5">
          <DeviceState device={device} />
          <span className="text-xs text-muted-foreground">{protocol?.name ?? config.protocol}</span>
          <div className="ms-auto -me-2 flex items-center">
            <Button size="sm" variant="ghost" onClick={onEdit}>
              {t('설정', 'Settings')}
            </Button>
            <Button size="icon-sm" variant="ghost" className="text-muted-foreground hover:text-destructive" title={t('삭제', 'Delete')} aria-label={t('삭제', 'Delete')} onClick={onDelete}>
              <Trash2Icon />
            </Button>
          </div>
        </div>
        {device.note && <div className="border-b px-4 py-2.5"><Note tone="error">{explain(device.note, language)}</Note></div>}
        <div className="flex min-h-12 flex-wrap items-center gap-x-2 gap-y-1.5 border-b px-4 py-2">
          <Button size="sm" disabled={busy} variant={device.running ? 'outline' : 'default'} onClick={() => void act(device.running ? 'stop_device' : 'start_device')}>
            {device.running ? <SquareIcon /> : <PlayIcon />}
            {device.running ? t('정지', 'Stop') : t('실행', 'Start')}
          </Button>
          <Button size="sm" variant="outline" onClick={() => setConnecting(true)}>
            <CableIcon />
            {t('접속 방법', 'How to connect')}
          </Button>
          <label className="flex items-center gap-2 text-[13px]">
            <Switch checked={device.frozen} disabled={!device.running} onCheckedChange={(on) => void call(on ? 'freeze_values' : 'unfreeze_values', { device: config.id }).catch(fail).then(refresh)} />
            {t('값 멈추기', 'Freeze values')}
          </label>
          <FaultButton device={device} refresh={refresh} fail={fail} />
        </div>
      </header>
      {connecting && (
        <ConnectDialog
          device={device}
          protocol={protocol}
          map={resolved}
          onEdit={() => {
            setConnecting(false);
            onEdit();
          }}
          onStart={() => void act('start_device')}
          onClose={() => setConnecting(false)}
        />
      )}
      {!device.running ? (
        <Empty title={t('실행하면 현재값이 보입니다', 'Start the device to see its values')} />
      ) : (
        <>
          {points.length > 12 && (
            <div className="flex h-12 shrink-0 items-center border-b px-4">
              <Input type="search" className="h-8" placeholder={t('항목이나 주소 찾기', 'Find a point or address')} aria-label={t('항목이나 주소 찾기', 'Find a point or address')} value={search} onChange={(event) => setSearch(event.target.value)} />
            </div>
          )}
          <ul className="min-h-0 flex-1 overflow-auto">
            <li className={cn(VALUE_COLUMNS, 'caption sticky top-0 z-10 h-9 border-b bg-card font-medium')} aria-hidden>
              <span className="truncate">{t('주소', 'Address')}</span>
              <span className="truncate">{t('이름', 'Name')}</span>
              <span className="truncate text-end">{t('현재값', 'Live value')}</span>
            </li>
            {shown.map((view) => (
              <Value key={view.name} view={view} address={addresses[view.name]} device={config.id} open={open === view.name} onToggle={toggle} fail={fail} same={signature(view)} />
            ))}
          </ul>
        </>
      )}
    </section>
  );
}

const VALUE_COLUMNS = 'grid w-full grid-cols-[minmax(56px,104px)_minmax(70px,1fr)_minmax(64px,auto)] items-center gap-2.5 px-4';

const signature = (view: PointView) => `${view.text}|${view.held}|${view.raw.join()}`;

// 0.5초마다 새 목록이 오므로 값이 그대로인 행은 다시 그리지 않는다
const Value = memo(
  function Value({ view, address, device, open, onToggle, fail }: { view: PointView; address: string | undefined; device: string; open: boolean; onToggle: (name: string) => void; fail: (error: unknown) => void; same: string }) {
    const { t } = usePreferences();
    return (
      <li className="border-b border-border/70 [contain-intrinsic-size:auto_36px] [content-visibility:auto]">
        <button className={cn(VALUE_COLUMNS, 'h-9 text-start text-[13px] outline-none hover:bg-muted/60 focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset', open && 'picked')} aria-expanded={open} onClick={() => onToggle(view.name)}>
          <span className="digits truncate text-muted-foreground" title={address}>{address}</span>
          <span className="truncate font-medium">{view.name}</span>
          <span className="flex min-w-0 items-center justify-end gap-1.5">
            {view.held && (
              <span className="flex shrink-0 items-center gap-1 text-xs font-medium text-warning">
                <LockIcon className="size-3" aria-hidden />
                {t('고정', 'Held')}
              </span>
            )}
            <span className="digits max-w-[180px] truncate">{view.text}</span>
          </span>
        </button>
        {open && (
          <div className="border-t border-border/70 bg-foreground/2 px-4 py-2.5">
            <LiveValue device={device} view={view} fail={fail} />
            {view.bits?.map((bit) => (
              <div key={bit.name} className="mt-1 font-mono text-xs text-muted-foreground">
                {bit.name} = {bit.value} {bit.label}
              </div>
            ))}
          </div>
        )}
      </li>
    );
  },
  (before, after) => before.same === after.same && before.open === after.open && before.address === after.address && before.device === after.device,
);
