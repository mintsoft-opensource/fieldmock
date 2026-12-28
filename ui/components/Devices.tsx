'use client';

import { cn } from 'cn';
import { LockIcon, PlayIcon, PlusIcon, SquareIcon } from 'lucide-react';
import { memo, useCallback, useEffect, useState } from 'react';
import { CopyButton, DeviceState, Empty, Note, type Question, Select } from '@/components/common';
import { DeviceForm } from '@/components/DeviceForm';
import { LiveValue } from '@/components/Inspector';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Switch } from '@/components/ui/switch';
import { formatAddress } from '@/lib/address';
import { call } from '@/lib/api';
import { isStale, newDevice, placeOf, protocolOf, rootOf, unitOf } from '@/lib/devices';
import { explain } from '@/lib/messages';
import { usePoll } from '@/lib/poll';
import { usePreferences } from '@/lib/preferences';
import { useProtocols } from '@/lib/protocols';
import type { Device, DeviceConfig, MapDetails, MapSummary, PointView, Snapshot } from '@/lib/types';

export type Scope = 'family' | 'all';

export function Devices({
  snapshot,
  map,
  scope,
  onScope,
  selected,
  onSelect,
  wanted,
  refresh,
  ask,
  fail,
  onCompare,
  onTraffic,
}: {
  snapshot: Snapshot | null;
  map: MapSummary | null;
  scope: Scope;
  onScope: (scope: Scope) => void;
  selected: string | null;
  onSelect: (id: string) => void;
  /** 이 맵을 만들 때 고른 프로토콜 */
  wanted: string | undefined;
  refresh: () => Promise<void>;
  ask: (question: Question) => void;
  fail: (error: unknown) => void;
  onCompare: (id: string) => void;
  onTraffic: (id: string) => void;
}) {
  const { t, language } = usePreferences();
  const protocols = useProtocols();
  const [form, setForm] = useState<{ device: DeviceConfig; create: boolean } | null>(null);
  const [busy, setBusy] = useState(false);
  const all = snapshot?.devices ?? [];
  const maps = snapshot?.maps ?? [];
  const root = map && rootOf(maps, map.id);
  const own = all.filter((device) => rootOf(maps, device.config.map) === root);
  const devices = scope === 'all' ? all : own;
  const current = devices.find((device) => device.config.id === selected) ?? devices.find((device) => device.config.map === map?.id) ?? devices[0];
  const running = devices.filter((device) => device.running);

  // 시작하지 못한 이유는 엔진이 기기마다 남겨 두므로 여기서 다시 알리지 않는다
  const each = async (method: 'start_device' | 'stop_device', targets: Device[]) => {
    setBusy(true);
    if (scope === 'all') await call(method === 'start_device' ? 'start_all' : 'stop_all').catch(fail);
    else for (const { config } of targets) await call(method, { id: config.id }).catch(() => {});
    await refresh();
    setBusy(false);
  };
  const freeze = async (on: boolean) => {
    const method = on ? 'freeze_values' : 'unfreeze_values';
    if (scope === 'all') await call(method).catch(fail);
    else for (const { config } of running) await call(method, { device: config.id }).catch(fail);
    await refresh();
  };

  return (
    <div className="flex h-full flex-col">
      <div className="flex min-h-10 flex-wrap items-center gap-2 border-b px-3 py-1">
        <Select
          className="w-44"
          aria-label={t('보일 기기', 'Devices to show')}
          value={scope}
          onChange={onScope}
          options={[
            { value: 'family', label: t(`이 맵과 변형 (${own.length})`, `This map and variants (${own.length})`) },
            { value: 'all', label: t(`전체 기기 (${all.length})`, `All devices (${all.length})`) },
          ]}
        />
        <Button size="sm" variant="outline" disabled={busy || running.length === devices.length} onClick={() => void each('start_device', devices.filter((device) => !device.running))}>
          <PlayIcon />
          {t('모두 실행', 'Start all')}
        </Button>
        <Button size="sm" variant="outline" disabled={busy || !running.length} onClick={() => void each('stop_device', running)}>
          <SquareIcon />
          {t('모두 정지', 'Stop all')}
        </Button>
        <label className="flex items-center gap-2 text-[13px]">
          <Switch checked={running.length > 0 && running.every((device) => device.frozen)} disabled={!running.length} onCheckedChange={(on) => void freeze(on)} />
          {t('값 멈추기', 'Freeze values')}
        </label>
        <Button size="sm" className="ml-auto" disabled={!map || !snapshot} onClick={() => map && snapshot && setForm({ create: true, device: newDevice(snapshot, protocols, map, wanted) })}>
          <PlusIcon />
          {t('기기 추가', 'Add device')}
        </Button>
      </div>
      {snapshot?.devicesError && (
        <div className="p-3">
          <Note tone="error">workspace.yaml: {snapshot.devicesError}</Note>
        </div>
      )}
      {!current ? (
        <Empty title={all.length ? t('이 맵으로 만든 기기가 없습니다', 'No device uses this map') : t('아직 기기가 없습니다', 'No devices yet')}>
          <p>{t('기기를 추가하면 수집기가 실제 기기처럼 접속할 수 있습니다.', 'Add a device and your collector can connect to it like a real one.')}</p>
        </Empty>
      ) : (
        <div className="flex min-h-0 flex-1">
          <ul className="w-56 shrink-0 overflow-auto border-r min-[1100px]:w-80" aria-label={t('기기', 'Devices')}>
            {devices.map((device) => (
              <li key={device.config.id}>
                <button
                  aria-current={device === current}
                  className={cn('flex min-h-12 w-full flex-col justify-center border-b px-3 py-1 text-left outline-none hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset', device === current && 'picked')}
                  onClick={() => onSelect(device.config.id)}
                >
                  <span className="flex w-full items-center gap-2 text-[13px]">
                    <span className="min-w-0 flex-1 truncate font-medium">{device.config.name}</span>
                    <DeviceState device={device} />
                  </span>
                  <span className="w-full truncate font-mono text-xs text-muted-foreground">{[placeOf(protocolOf(protocols, device.config), device.config), unitOf(protocolOf(protocols, device.config), device.config, language)].filter(Boolean).join(' · ')}</span>
                </button>
              </li>
            ))}
          </ul>
          <Details
            key={current.config.id}
            device={current}
            map={maps.find((other) => other.id === current.config.map)}
            refresh={refresh}
            fail={fail}
            onEdit={() => setForm({ create: false, device: current.config })}
            onCompare={() => onCompare(current.config.id)}
            onTraffic={() => onTraffic(current.config.id)}
            onDelete={() =>
              ask({
                title: t(`${current.config.name} 을(를) 삭제할까요?`, `Delete ${current.config.name}?`),
                body: t('기기만 지웁니다. 맵은 남습니다.', 'Only the device is removed. The map stays.'),
                action: t('삭제', 'Delete'),
                run: () => void call('delete_device', { id: current.config.id }).catch(fail).then(refresh),
              })
            }
          />
        </div>
      )}
      {form && (
        <DeviceForm
          initial={form.device}
          create={form.create}
          snapshot={snapshot}
          onClose={() => setForm(null)}
          onSaved={({ id, map }) => {
            setForm(null);
            if (rootOf(maps, map) !== root) onScope('all');
            onSelect(id);
            void refresh();
          }}
        />
      )}
    </div>
  );
}

function Details({ device, map, refresh, fail, onEdit, onCompare, onTraffic, onDelete }: { device: Device; map: MapSummary | undefined; refresh: () => Promise<void>; fail: (error: unknown) => void; onEdit: () => void; onCompare: () => void; onTraffic: () => void; onDelete: () => void }) {
  const { t, language } = usePreferences();
  const { config } = device;
  const protocol = protocolOf(useProtocols(), config);
  const place = placeOf(protocol, config);
  const [points, setPoints] = useState<PointView[]>([]);
  const [saved, setAddresses] = useState<Record<string, string>>({});
  // 이전 맵으로 실행 중이면 저장된 맵의 주소는 이 값의 주소가 아니다
  const addresses: Record<string, string> = isStale(device) ? {} : saved;
  const [open, setOpen] = useState<string | null>(null);
  const [search, setSearch] = useState('');
  const [busy, setBusy] = useState(false);
  usePoll(async () => setPoints((await call<{ points: PointView[] }>('read_points', { id: config.id })).points), 500, device.running);

  const rev = map?.rev;
  useEffect(() => {
    let current = true;
    call<MapDetails>('get_map', { id: config.map }).then(
      ({ resolved }) => current && resolved && setAddresses(Object.fromEntries(resolved.points.map((point) => [point.name, point.at ?? formatAddress(point.area, point.address, resolved.notation)]))),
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
    <section className="flex min-w-0 flex-1 flex-col" aria-label={config.name}>
      <header className="flex flex-col gap-2 border-b p-3">
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <h2 className="min-w-0 text-sm font-semibold break-words">{config.name}</h2>
          <DeviceState device={device} />
        </div>
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[13px]">
          <span className="font-mono select-text">{place}</span>
          {place && !place.startsWith('→') && <CopyButton text={place} />}
          <span className="text-muted-foreground">{[unitOf(protocol, config, language), protocol?.name ?? config.protocol, t(`맵: ${map?.name ?? config.map}`, `Map: ${map?.name ?? config.map}`)].filter(Boolean).join(' · ')}</span>
        </div>
        {device.note && <Note tone="error">{explain(device.note, language)}</Note>}
        <div className="flex flex-wrap gap-1.5">
          <Button size="sm" disabled={busy} variant={device.running ? 'outline' : 'default'} onClick={() => void act(device.running ? 'stop_device' : 'start_device')}>
            {device.running ? <SquareIcon /> : <PlayIcon />}
            {device.running ? t('정지', 'Stop') : t('실행', 'Start')}
          </Button>
          <Button size="sm" variant="outline" disabled={!device.running} onClick={onCompare}>
            {t('비교', 'Compare')}
          </Button>
          <Button size="sm" variant="outline" onClick={onTraffic}>
            {t('통신 보기', 'Traffic')}
          </Button>
          <Button size="sm" variant="outline" onClick={onEdit}>
            {t('설정', 'Settings')}
          </Button>
          <Button size="sm" variant="ghost" className="text-destructive" onClick={onDelete}>
            {t('삭제', 'Delete')}
          </Button>
        </div>
      </header>
      {!device.running ? (
        <Empty title={t('실행하면 현재값이 보입니다', 'Start the device to see its values')} />
      ) : (
        <>
          {points.length > 12 && (
            <div className="border-b px-3 py-1.5">
              <Input type="search" className="h-7 max-w-64" placeholder={t('항목이나 주소 찾기', 'Find a point or address')} aria-label={t('항목이나 주소 찾기', 'Find a point or address')} value={search} onChange={(event) => setSearch(event.target.value)} />
            </div>
          )}
          <ul className="min-h-0 flex-1 overflow-auto">
            {shown.map((view) => (
              <Value key={view.name} view={view} address={addresses[view.name]} device={config.id} open={open === view.name} onToggle={toggle} fail={fail} same={signature(view)} />
            ))}
          </ul>
        </>
      )}
    </section>
  );
}

const signature = (view: PointView) => `${view.text}|${view.held}|${view.raw.join()}`;

// 0.5초마다 새 목록이 오므로 값이 그대로인 행은 다시 그리지 않는다
const Value = memo(
  function Value({ view, address, device, open, onToggle, fail }: { view: PointView; address: string | undefined; device: string; open: boolean; onToggle: (name: string) => void; fail: (error: unknown) => void; same: string }) {
    const { t } = usePreferences();
    return (
      <li className="border-b border-border/60 [contain-intrinsic-size:auto_30px] [content-visibility:auto]">
        <button className="grid h-[30px] w-full grid-cols-[minmax(80px,0.8fr)_minmax(90px,1.2fr)_minmax(80px,1fr)_64px] items-center gap-3 px-3 text-left text-[13px] outline-none hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset" aria-expanded={open} onClick={() => onToggle(view.name)}>
          <span className="truncate font-mono text-muted-foreground" title={address}>{address}</span>
          <span className="truncate">{view.name}</span>
          <span className="truncate text-right font-mono">{view.text}</span>
          <span className="flex items-center gap-1 text-xs text-warning">
            {view.held && (
              <>
                <LockIcon className="size-3" aria-hidden />
                {t('고정', 'Held')}
              </>
            )}
          </span>
        </button>
        {open && (
          <div className="bg-muted/50 px-3 py-2">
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
