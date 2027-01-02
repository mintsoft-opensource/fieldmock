'use client';

import { PlayIcon } from 'lucide-react';
import { useState } from 'react';
import { Button } from '@/components/ui/button';
import { call } from '@/lib/api';
import { canBatch, newDevice, protocolOf } from '@/lib/devices';
import { slug } from '@/lib/edit';
import { usePreferences } from '@/lib/preferences';
import { familyOf, type Protocol } from '@/lib/protocols';
import type { DeviceConfig, MapSummary, Snapshot } from '@/lib/types';

/** 새 기기를 저장하고 켠다. 다른 프로그램이나 기기가 쓰는 포트는 건너뛴다. */
async function serve(snapshot: Snapshot, device: DeviceConfig): Promise<void> {
  const id = slug(device.name, (id) => snapshot.devices.some(({ config }) => config.id === id), 'device');
  let port = device.port;
  let create = true;
  for (let left = 20; ; left--, port++) {
    try {
      await call('save_device', { create, device: { ...device, id, port } });
      create = false;
      await call('start_device', { id });
      return;
    } catch (error) {
      if (!left || port >= 65535 || !/^port \d+ is already in use| already uses /.test(String(error))) throw error;
    }
  }
}

/** 서버가 없을 때의 안내. 실행할 수 없으면 까닭을 알린다 */
export function StartHint({ map, onFix }: { map: MapSummary | null; onFix: () => void }) {
  const { t } = usePreferences();
  if (map?.issues)
    return (
      <>
        <p>{t('맵의 문제를 고치면 실행할 수 있습니다', 'Fix the problems of the map first')}</p>
        <Button onClick={onFix}>{t('문제 고치기', 'Fix the problem')}</Button>
      </>
    );
  return <p>{t('서버 실행을 누르면 클라이언트가 접속할 수 있습니다.', 'Press Start server so that clients can connect.')}</p>;
}

/** 서버가 없는 맵에 서버를 만들어 켠다. 켜고 끄는 일은 서버 화면에서 한다 */
export function StartServer({ map, snapshot, protocols, wanted, refresh, fail, onSetup }: { map: MapSummary; snapshot: Snapshot; protocols: Protocol[]; /** 이 맵을 만들 때 고른 프로토콜 */ wanted: string | undefined; refresh: () => Promise<void>; fail: (error: unknown) => void; onSetup: () => void }) {
  const { t } = usePreferences();
  const [busy, setBusy] = useState(false);
  const start = async () => {
    const device = newDevice(snapshot, protocols, map, wanted);
    const protocol = protocolOf(protocols, device);
    // 접속할 서버나 필수 값이 있어야 하는 프로토콜은 사용자가 먼저 적어야 한다
    if (!protocol?.ready || !canBatch(protocol)) return onSetup();
    setBusy(true);
    await serve(snapshot, device).catch(fail);
    await refresh();
    setBusy(false);
  };
  return (
    <Button disabled={busy || map.issues > 0 || !!map.error || !protocols.some((protocol) => protocol.family === familyOf(map))} onClick={() => void start()}>
      <PlayIcon />
      {t('서버 실행', 'Start server')}
    </Button>
  );
}
