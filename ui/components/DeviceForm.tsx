'use client';

import { useState } from 'react';
import { FormDialog, FormRow, Note, Select } from '@/components/common';
import { SerialPort } from '@/components/SerialPort';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { Switch } from '@/components/ui/switch';
import { call } from '@/lib/api';
import { firstReady, freePort, freeUnit } from '@/lib/devices';
import { slug } from '@/lib/edit';
import { explain } from '@/lib/messages';
import { usePreferences } from '@/lib/preferences';
import { protocolNote, term } from '@/lib/protocol-text';
import { DEFAULT_PROTOCOL, familyOf, type OptionField, type Protocol, SERIAL_KEYS, type Transport, transportOf, useProtocols } from '@/lib/protocols';
import type { DeviceConfig, Snapshot } from '@/lib/types';

type Value = string | number | boolean | undefined;

export function DeviceForm({ initial, create, snapshot, onClose, onSaved }: { initial: DeviceConfig; create: boolean; snapshot: Snapshot | null; onClose: () => void; onSaved: (device: DeviceConfig) => void }) {
  const { t, language } = usePreferences();
  const protocols = useProtocols();
  const [device, setDevice] = useState(initial);
  const [text, setText] = useState({ port: String(initial.port), unit: String(initial.unitId) });
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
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
  const setOption = (key: string, value: Value) => {
    const { [key]: _, ...rest } = options;
    setDevice({ ...device, options: value === undefined || value === '' ? rest : { ...rest, [key]: value } });
  };

  const port = Number(text.port);
  const unitId = Number(text.unit);
  const portOk = !listens || (Number.isInteger(port) && port > 0 && port < 65536);
  const unitOk = !unit || (text.unit.trim() !== '' && Number.isInteger(unitId) && unitId >= unit.min && unitId <= unit.max);
  const everyone = device.host !== '127.0.0.1' && device.host !== '::1';
  const all = (protocol?.fields ?? []).filter((field) => field.key !== 'transport');
  const wire = all.filter((field) => (SERIAL_KEYS.includes(field.key) ? transport === 'serial' : field.key === 'target' && transport === 'client'));
  const rest = all.filter((field) => !SERIAL_KEYS.includes(field.key) && field.key !== 'target');
  const problem = (field: OptionField): string | null => {
    const value = options[field.key] ?? field.default;
    if (value === null || value === '') return field.required ? t('꼭 필요한 값입니다', 'Required') : null;
    if (field.kind !== 'number') return null;
    if (typeof value !== 'number') return t('숫자를 넣으세요', 'Enter a number');
    if ((field.min !== null && value < field.min) || (field.max !== null && value > field.max)) return t('{0}~{1} 사이여야 합니다', 'Must be between {0} and {1}', [field.min ?? '', field.max ?? '']);
    return null;
  };
  const ok = device.name.trim() !== '' && portOk && unitOk && !!protocol?.ready && (transport !== 'serial' || !!String(options.serial ?? '').trim()) && [...wire, ...rest].every((field) => !problem(field));

  const save = async () => {
    setBusy(true);
    try {
      const id = create ? slug(device.name, (id) => !!snapshot?.devices.some((other) => other.config.id === id), 'device') : device.id;
      const next = { ...device, id, host: device.host.trim(), port: portOk && port > 0 ? port : (protocol?.defaultPort ?? 5020), unitId: unit ? unitId : 1 };
      const saved = await call<{ device: DeviceConfig }>('save_device', { create, device: next });
      // 시작하지 못한 이유는 엔진이 기기에 남겨 목록에 계속 보인다
      if (create) await call('start_device', { id: saved.device.id }).catch(() => {});
      onSaved(saved.device);
    } catch (error) {
      setError(explain(error, language));
      setBusy(false);
    }
  };
  const option = (field: OptionField) => <Option key={`${protocol?.id}:${field.key}`} field={field} value={options[field.key]} problem={problem(field)} onChange={(value) => setOption(field.key, value)} />;

  return (
    <FormDialog
      title={create ? t('서버 추가', 'Add device') : t('{0} 설정', '{0} settings', [initial.name])}
      onClose={onClose}
      footer={
        <>
          {error && <p className="min-w-0 flex-1 text-[13px] break-words text-destructive" role="alert">{error}</p>}
          <Button variant="outline" onClick={onClose}>
            {t('취소', 'Cancel')}
          </Button>
          <Button type="submit" form="device" disabled={!ok || busy}>
            {create ? t('추가하고 실행', 'Add and start') : t('저장', 'Save')}
          </Button>
        </>
      }
    >
      <form
        id="device"
        className="flex flex-col gap-3"
        onSubmit={(event) => {
          event.preventDefault();
          if (ok && !busy) void save();
        }}
      >
        <FormRow label={t('이름', 'Name')}>
          <Input autoFocus value={device.name} onChange={(event) => setDevice({ ...device, name: event.target.value })} />
        </FormRow>
        <FormRow label={t('맵', 'Map')}>
          <Select
            value={device.map}
            onChange={(map) => (family(map) === family(device.map) ? setDevice({ ...device, map }) : choose(firstReady(protocols, family(map)), map))}
            options={(snapshot?.maps ?? []).map((map) => ({ value: map.id, label: map.name }))}
          />
        </FormRow>
        <FormRow label={t('프로토콜', 'Protocol')} hint={protocol && protocolNote(protocol, language)}>
          {choices.length > 1 ? (
            <Select value={protocol?.id ?? ''} onChange={(id) => choose(choices.find((protocol) => protocol.id === id))} options={choices.map((protocol) => ({ value: protocol.id, label: protocol.name, disabled: !protocol.ready }))} />
          ) : (
            <span className="pt-1.5 font-medium">{protocol?.name}</span>
          )}
        </FormRow>

        <Group title={t('연결', 'Connection')}>
          {protocol && protocol.transports.length > 1 && (
            <FormRow label={t('방식', 'Method')}>
              <Select value={transport} onChange={(value) => setOption('transport', value)} options={protocol.transports.map((value) => ({ value, label: transportName(value, t) }))} />
            </FormRow>
          )}
          {wire.map(option)}
          {listens && (
            <FormRow
              label={t('포트', 'Port')}
              error={portOk ? null : t('1~65535 사이여야 합니다', 'Must be between 1 and 65535')}
              hint={protocol?.standardPort && protocol.standardPort !== protocol.defaultPort ? t('규격 포트는 {0} 입니다', 'The standard port is {0}', [protocol.standardPort]) : undefined}
            >
              <Input className="digits w-32" value={text.port} aria-invalid={!portOk} onChange={(event) => setText({ ...text, port: event.target.value })} />
            </FormRow>
          )}
          {unit && (
            <FormRow label={term(unit.label, language)} error={unitOk ? null : t('{0}~{1} 사이여야 합니다', 'Must be between {0} and {1}', [unit.min, unit.max])}>
              <Input className="digits w-32" value={text.unit} aria-invalid={!unitOk} onChange={(event) => setText({ ...text, unit: event.target.value })} />
            </FormRow>
          )}
          {listens && (
            <FormRow label={t('접속 범위', 'Who can connect')} hint={t('같은 포트의 서버에 함께 적용됩니다', 'Applies to every device on this port')}>
              <Select
                value={everyone ? 'all' : 'local'}
                onChange={(value) => setDevice({ ...device, host: value === 'all' ? '0.0.0.0' : '127.0.0.1' })}
                options={[
                  { value: 'local', label: t('이 PC 에서만', 'This computer only') },
                  { value: 'all', label: t('같은 네트워크의 모든 장비', 'Every device on the network') },
                ]}
              />
            </FormRow>
          )}
          {listens && everyone && <Note>{t('네트워크의 누구나 이 서버에 접속할 수 있습니다. 읽기와 쓰기는 프로토콜과 항목의 쓰기 설정을 따릅니다. 믿을 수 있는 네트워크에서만 여세요.', 'Anyone on the network can connect to this device. What they can read and write depends on the protocol and on the write setting of each point. Use it only on a network you trust.')}</Note>}
        </Group>
        {rest.length > 0 && <Group title={t('{0} 설정', '{0} settings', [protocol!.name])}>{rest.map(option)}</Group>}
      </form>
    </FormDialog>
  );
}

function Group({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <section className="mt-2 flex flex-col gap-3 border-t pt-4">
      <h3 className="text-[13px] font-semibold">{title}</h3>
      {children}
    </section>
  );
}

const transportName = (transport: Transport, t: (ko: string, en: string) => string) =>
  ({ tcp: t('TCP 접속 받기', 'Accept TCP connections'), udp: t('UDP 로 받기', 'Receive over UDP'), serial: t('직렬 포트', 'Serial port'), client: t('서버로 접속하기', 'Connect to a server'), raw: t('이더넷', 'Ethernet') })[transport];

function Option({ field, value, problem, onChange }: { field: OptionField; value: Value; problem: string | null; onChange: (value: Value) => void }) {
  const { language } = usePreferences();
  const [text, setText] = useState(String(value ?? field.default ?? ''));
  const [touched, setTouched] = useState(false);
  const [typing, setTyping] = useState(false);
  const row = { label: term(field.label, language), hint: field.help ? term(field.help, language) : undefined };
  if (field.kind === 'flag')
    return (
      <FormRow {...row}>
        <span className="flex h-8 items-center">
          <Switch checked={(value ?? field.default) === true} onCheckedChange={(on) => onChange(on === field.default ? undefined : on)} />
        </span>
      </FormRow>
    );
  if (field.kind === 'select')
    return (
      <FormRow {...row}>
        <Select value={String(value ?? field.default ?? '')} onChange={(next) => onChange(next === field.default ? undefined : next)} options={field.choices} />
      </FormRow>
    );
  if (field.key === 'serial')
    return (
      <FormRow label={row.label} hint={typing ? row.hint : undefined}>
        <SerialPort className="flex-col" label={row.label} value={String(value ?? '')} onChange={onChange} onTyping={setTyping} />
      </FormRow>
    );
  // 아직 손대지 않은 필수 칸은 안내만 하고 오류로 칠하지 않는다
  const shown = touched || text !== '' ? problem : null;
  return (
    <FormRow {...row} error={shown} hint={problem && !shown ? `${problem}${row.hint ? `. ${row.hint}` : ''}` : row.hint}>
      <Input
        className="font-mono"
        value={text}
        aria-invalid={!!shown}
        onBlur={() => setTouched(true)}
        onChange={(event) => {
          const next = event.target.value;
          setText(next);
          if (next === String(field.default ?? '')) return onChange(undefined);
          onChange(field.kind === 'number' && next.trim() && Number.isFinite(Number(next)) ? Number(next) : next);
        }}
      />
    </FormRow>
  );
}
