'use client';

import { cn } from 'cn';
import { useState } from 'react';
import { CopyButton, Field, FormDialog, Note, Select, Snippet } from '@/components/common';
import { areaName } from '@/components/Inspector';
import { Button } from '@/components/ui/button';
import { formatAddress } from '@/lib/address';
import { countOf, orderOf, READ_FUNCTION } from '@/lib/connect';
import { placeOf } from '@/lib/devices';
import { EXAMPLES } from '@/lib/examples';
import { usePreferences } from '@/lib/preferences';
import { term } from '@/lib/protocol-text';
import { MODBUS, type Protocol, transportOf } from '@/lib/protocols';
import type { BaseMap, Device } from '@/lib/types';

/** 다른 프로그램이 이 기기에 접속해 값을 읽는 데 필요한 것 */
export function ConnectDialog({ device, protocol, map, onEdit, onStart, onClose }: { device: Device; protocol: Protocol | undefined; map: BaseMap | null; onEdit: () => void; onStart: () => void; onClose: () => void }) {
  const { t, language } = usePreferences();
  const { config } = device;
  const transport = transportOf(protocol, config.options);
  const listens = transport === 'tcp' || transport === 'udp';
  const local = config.host === '127.0.0.1' || config.host === '::1';
  const open = config.host === '0.0.0.0' || config.host === '::';
  const modbus = protocol?.family === MODBUS;
  const [name, setName] = useState('');
  const [written, setWritten] = useState(() => localStorage.getItem('example') ?? 'python');
  const example = EXAMPLES.find(({ id }) => id === written) ?? EXAMPLES[0]!;
  // 예제 라이브러리는 모두 Modbus TCP 클라이언트다
  const point = protocol?.id === 'modbus-tcp' && listens ? (map?.points.find((point) => point.name === name) ?? map?.points[0]) : undefined;
  const rows: [string, string, boolean][] = [
    [t('프로토콜', 'Protocol'), protocol?.name ?? config.protocol ?? '', false],
    ...(listens
      ? ([
          [t('주소 (IP)', 'Address (IP)'), open ? t('이 PC 의 IP 주소', 'IP address of this computer') : config.host, !open],
          [t('포트', 'Port'), String(config.port), true],
        ] as [string, string, boolean][])
      : ([[transport === 'serial' ? t('직렬 포트', 'Serial port') : t('접속할 곳', 'Connects to'), placeOf(protocol, config).replace(/^→ /, ''), true]] as [string, string, boolean][])),
    ...(protocol?.unit ? ([[term(protocol.unit.label, language), String(config.unitId), true]] as [string, string, boolean][]) : []),
  ];

  return (
    <FormDialog
      title={t('{0} 접속 방법', 'Connect to {0}', [config.name])}
      description={
        transport === 'client'
          ? t('이 기기는 서버로 직접 접속해 값을 보냅니다. 클라이언트도 같은 서버에 접속하면 값을 받습니다.', 'This device connects to a server and sends its values there. Connect your client to the same server to receive them.')
          : t('수집기나 SCADA 같은 클라이언트에 아래 값을 넣으면 실제 기기처럼 데이터를 읽습니다.', 'Enter these values in your collector or SCADA to read data as from a real device.')
      }
      className="sm:max-w-3xl"
      onClose={onClose}
      footer={<Button onClick={onClose}>{t('닫기', 'Close')}</Button>}
    >
      {!device.running && <Note action={<Button size="sm" variant="outline" onClick={onStart}>{t('실행', 'Start')}</Button>}>{t('서버가 멈춰 있어 지금은 접속할 수 없습니다.', 'The device is stopped, so nothing can connect now.')}</Note>}
      <dl className="grid grid-cols-[minmax(0,128px)_minmax(0,3fr)] items-center gap-x-3 rounded-lg border bg-card px-3.5 py-2 text-[13px]">
        {rows.map(([label, value, copy]) => (
          <div key={label} className="contents">
            <dt className="text-muted-foreground">{label}</dt>
            <dd className="flex min-h-7 items-center gap-3">
              <span className={cn('text-sm font-medium break-all select-text', copy && 'digits')}>{value}</span>
              {copy && value && <CopyButton text={value} />}
            </dd>
          </div>
        ))}
      </dl>
      {listens && local && (
        <Note tone="info" action={<Button size="sm" variant="outline" onClick={onEdit}>{t('접속 범위 바꾸기', 'Change who can connect')}</Button>}>
          {t('지금은 이 PC 에서 실행하는 클라이언트만 접속할 수 있습니다. 다른 PC 나 장비에서 읽으려면 접속 범위를 “같은 네트워크의 모든 장비”로 바꾸세요.', 'Only clients on this computer can connect now. To read from another computer, change “Who can connect” to “Every device on the network”.')}
        </Note>
      )}
      {listens && open && (
        <Note tone="info">
          {t('이 PC 의 IP 는 시스템 설정의 네트워크에서 볼 수 있습니다. 접속이 안 되면 방화벽에서 이 포트를 허용했는지 확인하세요.', 'Find the IP of this computer in the network settings of your system. If a client cannot connect, check that the firewall allows this port.')}
        </Note>
      )}
      {map && map.points.length > 0 && (
        <section className="flex flex-col gap-2">
          <h3 className="mt-2 text-[13px] font-semibold">{t('읽을 주소', 'Addresses to read')}</h3>
          <div className="max-h-64 overflow-auto rounded-lg border">
            <table className="w-full text-start text-[13px]">
              <thead className="caption sticky top-0 bg-card shadow-[inset_0_-1px_0_var(--border)]">
                <tr>
                  {[t('이름', 'Name'), t('주소', 'Address'), ...(modbus ? [t('기능 코드', 'Function'), t('시작 (0부터)', 'Start (from 0)'), t('개수', 'Count')] : []), t('타입', 'Type'), t('배율', 'Scale')].map((label) => (
                    <th key={label} className="h-9 px-3 text-start font-medium whitespace-nowrap">{label}</th>
                  ))}
                </tr>
              </thead>
              <tbody>
                {map.points.map((point) => (
                  <tr key={point.name} className="h-8 border-t border-border/70 whitespace-nowrap select-text first:border-t-0">
                    <td className="px-3 font-medium">{point.name}</td>
                    <td className="digits px-3">{point.at ?? formatAddress(point.area, point.address, map.notation)}</td>
                    {modbus && (
                      <>
                        <td className="px-3"><span className="digits">{READ_FUNCTION[point.area]}</span> <span className="text-xs text-muted-foreground">{areaName(point.area, t)}</span></td>
                        <td className="digits px-3">{point.address}</td>
                        <td className="digits px-3">{countOf(point)}</td>
                      </>
                    )}
                    <td className="digits px-3">{point.type} {modbus && <span className="text-xs text-muted-foreground">{orderOf(point, map)}</span>}</td>
                    <td className="px-3"><span className="digits">{point.type === 'bool' || point.type === 'string' ? '' : `×${point.scale ?? 1}${point.offset ? ` + ${point.offset}` : ''}`}</span>{point.unit ? ` ${point.unit}` : ''}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          {modbus && map.unmapped === 'error' && (
            <p className="text-xs text-muted-foreground">{t('맵에 없는 주소가 하나라도 섞이면 오류 02 로 거부합니다. 빈 주소를 건너뛰어 나눠 읽거나, 맵 설정에서 없는 주소를 0 으로 응답하게 바꾸세요.', 'A request that includes any address missing from the map is refused with error 02. Read around the gaps, or let unmapped addresses reply with 0 in the map settings.')}</p>
          )}
        </section>
      )}
      {point && map && (
        <section className="flex flex-col gap-3">
          <h3 className="mt-2 text-[13px] font-semibold">{t('코드로 읽기', 'Read it from code')}</h3>
          <div className="grid grid-cols-2 gap-3">
            <Field label={t('개발 언어', 'Programming language')}>
              <Select
                value={example.id}
                onChange={(id) => {
                  setWritten(id);
                  localStorage.setItem('example', id);
                }}
                options={EXAMPLES.map(({ id, name }) => ({ value: id, label: name }))}
              />
            </Field>
            <Field label={t('읽을 항목', 'Point to read')}>
              <Select value={point.name} onChange={setName} options={map.points.map(({ name }) => name)} />
            </Field>
          </div>
          <p className="text-[13px] text-muted-foreground">{t('라이브러리를 설치합니다.', 'Install the library.')}</p>
          <Snippet text={example.install} />
          <p className="text-[13px] text-muted-foreground">{t('{0} 파일로 저장해 실행합니다. 주석에 타입, 순서, 배율이 있습니다.', 'Save this as {0} and run it. The comment gives the type, order and scale.', [example.file])}</p>
          <Snippet text={example.code(point, map, { host: open ? '127.0.0.1' : config.host, port: config.port, unit: config.unitId })} />
        </section>
      )}
    </FormDialog>
  );
}
