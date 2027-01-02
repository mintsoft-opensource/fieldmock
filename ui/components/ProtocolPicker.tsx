'use client';

import { cn } from 'cn';
import { useId, useMemo, useRef, useState } from 'react';
import { Input } from '@/components/ui/input';
import { composing } from '@/lib/keys';
import { usePreferences } from '@/lib/preferences';
import { ALIASES, groupOf, GROUPS, protocolNote } from '@/lib/protocol-text';
import { type Protocol, useProtocols } from '@/lib/protocols';

/** 프로토콜 이름, 제조사, 주소 모양으로 찾는다. 만들 수 없는 것도 골라 이유를 읽을 수 있다. */
export function ProtocolPicker({ value, onChange, autoFocus }: { value: string; onChange: (protocol: Protocol) => void; autoFocus?: boolean }) {
  const { t, language } = usePreferences();
  const protocols = useProtocols();
  const [search, setSearch] = useState('');
  const list = useRef<HTMLUListElement>(null);
  const id = useId();

  const groups = useMemo(() => {
    const wanted = search.trim().toLowerCase();
    const found = protocols.filter((protocol) => [protocol.id, protocol.name, ALIASES[protocol.id], protocol.address, ...protocol.examples].join(' ').toLowerCase().includes(wanted));
    return [...GROUPS.map((group) => ({ ...group, items: found.filter((protocol) => protocol.ready && groupOf(protocol.id) === group.id) })), { id: 'blocked', ko: '지원 불가', en: 'Not possible', items: found.filter((protocol) => !protocol.ready) }].filter((group) => group.items.length);
  }, [protocols, search]);
  const rows = groups.flatMap((group) => group.items);
  const current = protocols.find((protocol) => protocol.id === value);

  const move = (event: React.KeyboardEvent) => {
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (!step || composing(event) || !rows.length) return;
    event.preventDefault();
    const at = rows.findIndex((protocol) => protocol.id === value);
    const next = rows[at < 0 ? 0 : Math.max(0, Math.min(rows.length - 1, at + step))]!;
    onChange(next);
    list.current?.querySelector(`[data-id="${next.id}"]`)?.scrollIntoView({ block: 'nearest' });
  };

  return (
    <div className="grid h-72 grid-cols-[250px_minmax(0,1fr)] overflow-hidden rounded-lg border">
      <div className="flex min-h-0 flex-col border-e bg-card">
        <div className="border-b p-2">
          <Input
            autoFocus={autoFocus}
            role="combobox"
            aria-expanded
            aria-controls={id}
            aria-activedescendant={rows.some((protocol) => protocol.id === value) ? `${id}-${value}` : undefined}
            aria-label={t('프로토콜 찾기', 'Find a protocol')}
            placeholder={t('이름, 제조사, 주소 (예: 지멘스, D100)', 'Name, vendor or address (e.g. Siemens, D100)')}
            value={search}
            onChange={(event) => setSearch(event.target.value)}
            onKeyDown={move}
          />
        </div>
        <ul ref={list} id={id} role="listbox" aria-label={t('프로토콜', 'Protocols')} className="min-h-0 flex-1 overflow-y-auto pb-1">
          {groups.map((group) => (
            <li key={group.id} role="presentation">
              <p className="caption px-3 pt-2.5 pb-1 font-medium">{t(group.ko, group.en)}</p>
              <ul role="presentation">
                {group.items.map((protocol) => (
                  <li
                    key={protocol.id}
                    id={`${id}-${protocol.id}`}
                    data-id={protocol.id}
                    role="option"
                    aria-selected={protocol.id === value}
                    className={cn('flex h-7 cursor-default items-center gap-2 px-3 text-[13px]', protocol.id === value ? 'picked font-semibold' : 'hover:bg-foreground/5', !protocol.ready && 'text-muted-foreground')}
                    onClick={() => onChange(protocol)}
                  >
                    <span className="min-w-0 flex-1 truncate">{protocol.name}</span>
                    {protocol.ready && protocol.support === 'partial' && <span className="text-xs text-muted-foreground">{t('일부 지원', 'partial')}</span>}
                  </li>
                ))}
              </ul>
            </li>
          ))}
          {!rows.length && <li className="p-3 text-[13px] text-muted-foreground">{protocols.length ? t('찾는 프로토콜이 없습니다', 'Nothing found') : t('불러오는 중', 'Loading')}</li>}
        </ul>
      </div>
      <div className="overflow-y-auto p-4 text-[13px] leading-5" aria-live="polite">{current && <ProtocolDetails protocol={current} />}</div>
    </div>
  );
}

export function ProtocolDetails({ protocol }: { protocol: Protocol }) {
  const { t, language } = usePreferences();
  const same = useProtocols().filter((other) => other.family === protocol.family && other.id !== protocol.id && other.ready);
  return (
    <div className="flex flex-col gap-2 select-text">
      <p className="text-sm font-semibold">{protocol.name}</p>
      <p>{protocolNote(protocol, language)}</p>
      {protocol.ready && (
        <dl className="mt-1 grid grid-cols-[minmax(0,96px)_minmax(0,3fr)] gap-x-3 gap-y-1.5 border-t pt-3">
          <dt className="text-muted-foreground">{t('지원 범위', 'Support')}</dt>
          <dd>{protocol.support === 'full' ? t('수집에 필요한 기능 지원', 'Everything a collector needs') : t('일부 지원', 'Partial')}</dd>
          <dt className="text-muted-foreground">{t('주소 예', 'Addresses')}</dt>
          <dd className="font-mono text-xs leading-5 break-words">{protocol.examples.join('  ')}</dd>
          <dt className="text-muted-foreground">{t('비교 방법', 'Comparison')}</dt>
          <dd>{protocol.verify === 'wire' ? t('앱이 실제로 요청을 보내 읽습니다', 'The app reads the device over the network') : t('두 맵의 설정을 비교합니다 (통신하지 않음)', 'The two maps are compared, without communicating')}</dd>
          {same.length > 0 && (
            <>
              <dt className="text-muted-foreground">{t('같은 맵 사용', 'Shares maps')}</dt>
              <dd>{same.map((other) => other.name).join(', ')}</dd>
            </>
          )}
        </dl>
      )}
    </div>
  );
}
