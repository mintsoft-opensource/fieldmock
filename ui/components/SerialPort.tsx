'use client';

import { cn } from 'cn';
import { useEffect, useState } from 'react';
import { Select } from '@/components/common';
import { Input } from '@/components/ui/input';
import { call } from '@/lib/api';
import { usePreferences } from '@/lib/preferences';

/** 이 컴퓨터에 꽂힌 포트에서 고른다. 어댑터를 나중에 꽂아도 목록에 나온다 */
export function SerialPort({ label, value, onChange, onTyping, className }: { label: string; value: string; onChange: (value: string) => void; onTyping?: (typing: boolean) => void; className?: string }) {
  const { t } = usePreferences();
  const [ports, setPorts] = useState<{ path: string; label: string }[]>([]);
  /** 직접 적는 중인 이름. 다 적어야 넘긴다 */
  const [typed, setTyped] = useState<string | null>(null);
  useEffect(() => {
    const load = () => void call<{ ports: typeof ports }>('list_serial_ports').then(({ ports }) => setPorts(ports)).catch(() => {});
    load();
    const timer = setInterval(load, 2000);
    return () => clearInterval(timer);
  }, []);
  const missing = value !== '' && !ports.some(({ path }) => path === value);
  return (
    <div className={cn('flex gap-2', className)}>
      <Select
        aria-label={label}
        value={typed === null ? value : '*'}
        onChange={(next) => {
          const typing = next === '*';
          setTyped(typing ? value : null);
          onTyping?.(typing);
          if (!typing) onChange(next);
        }}
        options={[
          { value: '', label: t('포트 고르기', 'Choose a port'), disabled: true },
          ...ports.map(({ path, label }) => ({ value: path, label: label ? `${path} (${label})` : path })),
          ...(missing && typed === null ? [{ value, label: value }] : []),
          { value: '*', label: t('직접 입력', 'Type the path') },
        ]}
      />
      {typed !== null && (
        <Input
          autoFocus
          className="font-mono"
          aria-label={label}
          value={typed}
          onChange={(event) => setTyped(event.target.value)}
          onBlur={() => onChange(typed.trim())}
          onKeyDown={(event) => event.key === 'Enter' && onChange(typed.trim())}
        />
      )}
    </div>
  );
}
