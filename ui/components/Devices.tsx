'use client';

import { cn } from 'cn';
import { PencilIcon, PlayIcon, PlusIcon, SquareIcon, Trash2Icon } from 'lucide-react';
import { useState } from 'react';
import { Empty, Field, Note, type Question, Select } from '@/components/common';
import { LiveValue } from '@/components/Inspector';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import { Switch } from '@/components/ui/switch';
import { call } from '@/lib/api';
import { slug } from '@/lib/edit';
import { explain } from '@/lib/messages';
import { protocolNote, term } from '@/lib/protocol-text';
import { usePoll } from '@/lib/poll';
import { usePreferences } from '@/lib/preferences';
import { DEFAULT_PROTOCOL, familyOf, type OptionField, type Protocol, SERIAL_KEYS, type Transport, transportOf, useProtocols } from '@/lib/protocols';
import type { Device, DeviceConfig, PointView, Snapshot } from '@/lib/types';

export function Devices({
  snapshot,
  defaultMap,
  refresh,
  ask,
  fail,
}: {
  snapshot: Snapshot | null;
  defaultMap: string | null;
  refresh: () => Promise<void>;
  ask: (question: Question) => void;
  fail: (error: unknown) => void;
}) {
  const { t, language } = usePreferences();
  const [selected, setSelected] = useState<string | null>(null);
  const [editing, setEditing] = useState<{ device: DeviceConfig; create: boolean } | null>(null);
  const protocols = useProtocols();
  const devices = snapshot?.devices ?? [];
  const current = devices.find((device) => device.config.id === selected) ?? devices[0];

  const act = async (method: string, params: object = {}) => {
    try {
      const result = await call<{ errors?: { id: string; error: string }[] } | null>(method, params);
      if (result?.errors?.[0]) fail(result.errors[0].error);
    } catch (error) {
      fail(error);
    }
    await refresh();
  };

  const add = () => {
    const map = snapshot?.maps.find((other) => other.id === defaultMap) ?? snapshot?.maps[0];
    if (!map) return;
    const protocol = firstReady(protocols, familyOf(map));
    const port = protocol ? freePort(snapshot, protocol, '') : 5020;
    const unitId = protocol ? freeUnit(snapshot, protocol, port, '') : 1;
    setEditing({ create: true, device: { id: '', name: map.name, map: map.id, protocol: protocol?.id, options: {}, host: '127.0.0.1', port, unitId } });
  };

  const running = devices.some((device) => device.running);
  const frozen = devices.some((device) => device.running) && devices.every((device) => !device.running || device.frozen);
  return (
    <div className="flex h-full flex-col">
      <div className="flex flex-wrap items-center gap-2 border-b px-3 py-2">
        <Button size="sm" disabled={!snapshot?.maps.length} onClick={add}>
          <PlusIcon />
          {t('기기 추가', 'Add device')}
        </Button>
        <Button size="sm" variant="outline" disabled={devices.every((device) => device.running)} onClick={() => void act('start_all')}>
          <PlayIcon />
          {t('모두 실행', 'Start all')}
        </Button>
        <Button size="sm" variant="outline" disabled={!running} onClick={() => void act('stop_all')}>
          <SquareIcon />
          {t('모두 정지', 'Stop all')}
        </Button>
        <label className="ml-auto flex items-center gap-2 text-[13px]">
          <Switch checked={frozen} disabled={!running} onCheckedChange={(on) => void act(on ? 'freeze_values' : 'unfreeze_values')} />
          {t('모든 값 멈추기', 'Freeze all values')}
        </label>
      </div>
      {snapshot?.devicesError && (
        <div className="p-3">
          <Note tone="error">workspace.yaml: {snapshot.devicesError}</Note>
        </div>
      )}
      {devices.length === 0 ? (
        <Empty title={t('아직 기기가 없습니다', 'No devices yet')}>{t('맵을 골라 기기를 추가하면 실제 기기처럼 접속할 수 있습니다.', 'Add a device for a map and connect to it like a real one.')}</Empty>
      ) : (
        <div className="flex min-h-0 flex-1">
          <ul className="w-[46%] min-w-80 overflow-auto border-r" aria-label={t('기기', 'Devices')}>
            {devices.map((device) => {
              const { config } = device;
              const protocol = protocols.find((protocol) => protocol.id === (config.protocol ?? DEFAULT_PROTOCOL));
              const transport = transportOf(protocol, config.options);
              const place = transport === 'serial' ? config.options?.serial : transport === 'client' ? `→ ${config.options?.target ?? protocol?.fields.find((field) => field.key === 'target')?.default}` : `${config.host}:${config.port}`;
              return (
                <li key={config.id} className={cn('flex items-center gap-2 border-b px-3 py-1.5', current === device && 'bg-muted/60')}>
                  <button className="min-w-0 flex-1 rounded-sm text-left outline-none focus-visible:ring-2 focus-visible:ring-ring" onClick={() => setSelected(config.id)}>
                    <span className="flex items-baseline gap-2 text-[13px]">
                      <span className="truncate font-medium">{config.name}</span>
                      <span className={cn('shrink-0 text-xs', device.running ? 'text-success' : 'text-muted-foreground')}>
                        {device.running ? (device.frozen ? t('실행 중 · 값 멈춤', 'Running · frozen') : t('실행 중', 'Running')) : t('정지', 'Stopped')}
                      </span>
                    </span>
                    <span className="block truncate font-mono text-xs text-muted-foreground">
                      {String(place)}
                      {protocol?.unit && ` · ${term(protocol.unit.label, language)} ${config.unitId}`} · {protocol?.name ?? config.protocol} · {config.map}
                    </span>
                    {device.note && <span className="block text-xs text-destructive">{explain(device.note, language)}</span>}
                  </button>
                  <Button
                    size="icon-sm"
                    variant="outline"
                    aria-label={device.running ? t(`${config.name} 정지`, `Stop ${config.name}`) : t(`${config.name} 실행`, `Start ${config.name}`)}
                    onClick={() => void act(device.running ? 'stop_device' : 'start_device', { id: config.id })}
                  >
                    {device.running ? <SquareIcon /> : <PlayIcon />}
                  </Button>
                  <Button size="icon-sm" variant="ghost" aria-label={t(`${config.name} 설정`, `Edit ${config.name}`)} onClick={() => setEditing({ create: false, device: config })}>
                    <PencilIcon />
                  </Button>
                  <Button
                    size="icon-sm"
                    variant="ghost"
                    aria-label={t(`${config.name} 삭제`, `Delete ${config.name}`)}
                    onClick={() =>
                      ask({
                        title: t(`${config.name} 을(를) 삭제할까요?`, `Delete ${config.name}?`),
                        body: t('기기만 지웁니다. 맵은 남습니다.', 'Only the device is removed. The map stays.'),
                        action: t('삭제', 'Delete'),
                        run: () => void act('delete_device', { id: config.id }),
                      })
                    }
                  >
                    <Trash2Icon />
                  </Button>
                </li>
              );
            })}
          </ul>
          <div className="min-w-0 flex-1 overflow-auto p-3">{current && <Values key={current.config.id} device={current} fail={fail} />}</div>
        </div>
      )}
      <DeviceDialog
        key={editing ? `${editing.device.id}:${editing.create}` : 'closed'}
        editing={editing}
        snapshot={snapshot}
        onClose={() => setEditing(null)}
        onSaved={(id) => {
          setEditing(null);
          setSelected(id);
          void refresh();
        }}
      />
    </div>
  );
}

function Values({ device, fail }: { device: Device; fail: (error: unknown) => void }) {
  const { t } = usePreferences();
  const [points, setPoints] = useState<PointView[]>([]);
  const [open, setOpen] = useState<string | null>(null);
  usePoll(async () => setPoints((await call<{ points: PointView[] }>('read_points', { id: device.config.id })).points), 500, device.running);
  if (!device.running) return <Empty title={t('실행하면 현재값이 보입니다', 'Start the device to see its values')} />;
  return (
    <ul>
      {points.map((point) => (
        <li key={point.name} className="border-b py-1">
          <button className="flex w-full items-baseline gap-3 rounded-sm text-left text-[13px] outline-none focus-visible:ring-2 focus-visible:ring-ring" aria-expanded={open === point.name} onClick={() => setOpen(open === point.name ? null : point.name)}>
            <span className="min-w-0 flex-1 truncate">
              {point.name}
              {point.held && <span className="text-xs text-warning"> · {t('고정됨', 'held')}</span>}
            </span>
            <span className="truncate font-mono tabular-nums">{point.text}</span>
          </button>
          {open === point.name && (
            <div className="py-1.5">
              <LiveValue device={device.config.id} view={point} fail={fail} />
              {point.bits?.map((bit) => (
                <div key={bit.name} className="mt-1 font-mono text-xs text-muted-foreground">
                  {bit.name} = {bit.value} {bit.label}
                </div>
              ))}
            </div>
          )}
        </li>
      ))}
    </ul>
  );
}

function DeviceDialog({ editing, snapshot, onClose, onSaved }: { editing: { device: DeviceConfig; create: boolean } | null; snapshot: Snapshot | null; onClose: () => void; onSaved: (id: string) => void }) {
  const { t, language } = usePreferences();
  const protocols = useProtocols();
  const [device, setDevice] = useState(editing?.device);
  const [text, setText] = useState({ port: String(editing?.device.port ?? ''), unit: String(editing?.device.unitId ?? '') });
  const [error, setError] = useState<string | null>(null);
  if (!editing || !device) return null;
  const family = (map: string) => familyOf(snapshot?.maps.find((other) => other.id === map));
  const choices = protocols.filter((protocol) => protocol.family === family(device.map));
  const protocol = choices.find((protocol) => protocol.id === (device.protocol ?? DEFAULT_PROTOCOL));
  const options = device.options ?? {};
  const transport = transportOf(protocol, options);
  const listens = transport === 'tcp' || transport === 'udp';
  const unit = protocol?.unit ?? null;

  const choose = (next: Protocol | undefined, map = device.map) => {
    if (!next) return setDevice({ ...device, map });
    const port = freePort(snapshot, next, device.id);
    setDevice({ ...device, map, protocol: next.id, options: {} });
    setText({ port: String(port), unit: String(freeUnit(snapshot, next, port, device.id)) });
  };
  const setOption = (key: string, value: string | number | boolean | undefined) => {
    const { [key]: _, ...rest } = options;
    setDevice({ ...device, options: value === undefined || value === '' ? rest : { ...rest, [key]: value } });
  };

  const port = Number(text.port);
  const unitId = Number(text.unit);
  const portOk = !listens || (Number.isInteger(port) && port > 0 && port < 65536);
  const unitOk = !unit || (text.unit.trim() !== '' && Number.isInteger(unitId) && unitId >= unit.min && unitId <= unit.max);
  const everyone = device.host !== '127.0.0.1' && device.host !== '::1';
  const fields = (protocol?.fields ?? []).filter((field) => (field.key === 'transport' ? false : SERIAL_KEYS.includes(field.key) ? transport === 'serial' : field.key === 'target' ? transport === 'client' : true));
  const save = async () => {
    try {
      const id = editing.create ? slug(device.name, (id) => !!snapshot?.devices.some((other) => other.config.id === id), 'device') : device.id;
      const next = { ...device, id, host: device.host.trim(), port: portOk && port > 0 ? port : (protocol?.defaultPort ?? 5020), unitId: unit ? unitId : 1 };
      const saved = await call<{ device: DeviceConfig }>('save_device', { create: editing.create, device: next });
      if (editing.create) await call('start_device', { id: saved.device.id }).catch(() => {});
      onSaved(saved.device.id);
    } catch (error) {
      setError(explain(error, language));
    }
  };
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="max-h-[90vh] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{editing.create ? t('기기 추가', 'Add device') : t('기기 설정', 'Device settings')}</DialogTitle>
        </DialogHeader>
        <form
          id="device"
          className="grid grid-cols-2 gap-3"
          onSubmit={(event) => {
            event.preventDefault();
            void save();
          }}
        >
          <Field label={t('이름', 'Name')} className="col-span-2">
            <Input autoFocus value={device.name} onChange={(event) => setDevice({ ...device, name: event.target.value })} />
          </Field>
          <Field label={t('맵', 'Map')} className="col-span-2">
            <Select
              value={device.map}
              onChange={(map) => (family(map) === family(device.map) ? setDevice({ ...device, map }) : choose(firstReady(protocols, family(map)), map))}
              options={(snapshot?.maps ?? []).map((map) => ({ value: map.id, label: map.name }))}
            />
          </Field>
          {choices.length > 0 && (
            <Field label={t('프로토콜', 'Protocol')} className={protocol && protocol.transports.length > 1 ? undefined : 'col-span-2'}>
              <Select value={protocol?.id ?? ''} onChange={(id) => choose(choices.find((protocol) => protocol.id === id))} options={choices.map((protocol) => ({ value: protocol.id, label: protocol.name, disabled: !protocol.ready }))} />
            </Field>
          )}
          {protocol && protocol.transports.length > 1 && (
            <Field label={t('연결 방식', 'Connection')}>
              <Select value={transport} onChange={(value) => setOption('transport', value)} options={protocol.transports.map((value) => ({ value, label: transportName(value, t) }))} />
            </Field>
          )}
          {protocol && protocol.support !== 'full' && protocol.note && <p className="col-span-2 text-xs text-muted-foreground">{protocolNote(protocol, language)}</p>}
          {listens && (
            <Field label={t('포트', 'Port')} hint={protocol?.standardPort && protocol.standardPort !== protocol.defaultPort ? t(`규격 포트는 ${protocol.standardPort}`, `The standard port is ${protocol.standardPort}`) : undefined}>
              <Input className="font-mono" value={text.port} aria-invalid={!portOk} onChange={(event) => setText({ ...text, port: event.target.value })} />
            </Field>
          )}
          {unit && (
            <Field label={term(unit.label, language)} hint={unitOk ? undefined : `${unit.min}~${unit.max}`}>
              <Input className="font-mono" value={text.unit} aria-invalid={!unitOk} onChange={(event) => setText({ ...text, unit: event.target.value })} />
            </Field>
          )}
          {fields.map((field) => (
            <Option key={`${protocol?.id}:${field.key}`} field={field} value={options[field.key]} onChange={(value) => setOption(field.key, value)} />
          ))}
          {listens && (
            <Field label={t('접속 범위', 'Who can connect')} hint={t('같은 포트의 기기에 함께 적용됩니다', 'Applies to every device on this port')} className="col-span-2">
              <Select
                value={everyone ? 'all' : 'local'}
                onChange={(value) => setDevice({ ...device, host: value === 'all' ? '0.0.0.0' : '127.0.0.1' })}
                options={[
                  { value: 'local', label: t('이 PC 에서만', 'This computer only') },
                  { value: 'all', label: t('같은 네트워크의 모든 장비', 'Every device on the network') },
                ]}
              />
            </Field>
          )}
          {listens && everyone && (
            <div className="col-span-2">
              <Note>{t('시뮬레이터에는 접속 제한이 없어 네트워크의 누구나 값을 읽고 쓸 수 있습니다.', 'The simulator does not restrict access, so anyone on the network can read and write values.')}</Note>
            </div>
          )}
        </form>
        {error && <Note tone="error">{error}</Note>}
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            {t('취소', 'Cancel')}
          </Button>
          <Button type="submit" form="device" disabled={!device.name.trim() || !portOk || !unitOk}>
            {editing.create ? t('추가하고 실행', 'Add and start') : t('저장', 'Save')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

const firstReady = (protocols: Protocol[], family: string) => {
  const own = protocols.filter((protocol) => protocol.family === family);
  return own.find((protocol) => protocol.ready) ?? own[0];
};

/** 기기끼리 포트를 함께 쓰지 못하는 프로토콜은 비어 있는 다음 포트를 준다. */
function freePort(snapshot: Snapshot | null, protocol: Protocol, self: string): number {
  let port = protocol.defaultPort ?? 5020;
  const used = (snapshot?.devices ?? []).filter(({ config }) => config.id !== self && !(protocol.unit && (config.protocol ?? DEFAULT_PROTOCOL) === protocol.id)).map(({ config }) => config.port);
  while (used.includes(port) && port < 65535) port++;
  return port;
}

function freeUnit(snapshot: Snapshot | null, protocol: Protocol, port: number, self: string): number {
  const { min, max } = protocol.unit ?? { min: 1, max: 1 };
  const used = (snapshot?.devices ?? []).filter(({ config }) => config.port === port && config.id !== self).map(({ config }) => config.unitId);
  for (let unit = Math.max(1, min); unit <= max; unit++) if (!used.includes(unit)) return unit;
  return Math.max(1, min);
}

const transportName = (transport: Transport, t: (ko: string, en: string) => string) =>
  ({ tcp: 'TCP', udp: 'UDP', serial: t('직렬 포트', 'Serial port'), client: t('서버로 접속', 'Connect to a server'), raw: t('이더넷', 'Ethernet') })[transport];

function Option({ field, value, onChange }: { field: OptionField; value: string | number | boolean | undefined; onChange: (value: string | number | boolean | undefined) => void }) {
  const { language } = usePreferences();
  const label = term(field.label, language);
  const hint = field.help ? term(field.help, language) : undefined;
  const [text, setText] = useState(String(value ?? field.default ?? ''));
  if (field.kind === 'flag')
    return (
      <div className="flex flex-col gap-1">
        <label className="flex items-center gap-2 pt-5 text-[13px]">
          <Switch checked={(value ?? field.default) === true} onCheckedChange={(on) => onChange(on === field.default ? undefined : on)} />
          {label}
        </label>
        {hint && <span className="text-xs text-muted-foreground">{hint}</span>}
      </div>
    );
  if (field.kind === 'select')
    return (
      <Field label={label} hint={hint}>
        <Select value={String(value ?? field.default ?? '')} onChange={(next) => onChange(next === field.default ? undefined : next)} options={field.choices} />
      </Field>
    );
  const number = field.kind === 'number';
  return (
    <Field label={label} hint={hint}>
      <Input
        className="font-mono"
        required={field.required}
        value={text}
        aria-invalid={number && text.trim() !== '' && !Number.isFinite(Number(text))}
        onChange={(event) => {
          const next = event.target.value;
          setText(next);
          if (next === String(field.default ?? '')) return onChange(undefined);
          // 잘못 적은 숫자는 그대로 넘겨 엔진이 이유를 말하게 한다
          onChange(number && next.trim() && Number.isFinite(Number(next)) ? Number(next) : next);
        }}
      />
    </Field>
  );
}
