'use client';

import { CheckIcon, Trash2Icon } from 'lucide-react';
import { useState } from 'react';
import { FormDialog, FormRow } from '@/components/common';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
import { type AiCli, type CustomCli, removeCli, saveCli } from '@/lib/api';
import { explain } from '@/lib/messages';
import { usePreferences } from '@/lib/preferences';

const EMPTY: CustomCli = { name: '', acp: '' };

/** 찾은 AI CLI 를 보이고, 목록에 없는 CLI 를 등록한다 */
export function CliDialog({ clis, onLook, onMcp, onClose }: { clis: AiCli[]; onLook: () => Promise<void>; onMcp: () => void; onClose: () => void }) {
  const { t, language } = usePreferences();
  const [form, setForm] = useState(EMPTY);
  const [error, setError] = useState('');
  const act = (work: Promise<void>, done?: () => void) =>
    work.then(
      () => {
        setError('');
        done?.();
        return onLook();
      },
      (reason) => setError(explain(reason, language)),
    );
  // 쓸 수 있는 것을 먼저 보인다
  const shown = [...clis].sort((a, b) => Number(!!b.custom) - Number(!!a.custom) || Number(b.installed) - Number(a.installed));

  return (
    <FormDialog
      title={t('AI CLI', 'AI CLI')}
      description={t('이 컴퓨터에 설치된 CLI 를 저절로 찾습니다. 로그인과 요금은 각 CLI 의 계정을 따릅니다.', 'CLIs installed on this computer are found automatically. Sign-in and billing follow the account of each CLI.')}
      onClose={onClose}
      footer={
        <>
          <Button variant="outline" className="me-auto" onClick={onMcp}>
            {t('다른 AI 앱 연결', 'Connect other AI apps')}
          </Button>
          <Button onClick={onClose}>{t('닫기', 'Close')}</Button>
        </>
      }
    >
      <ul className="inset-box max-h-60 shrink-0 divide-y overflow-y-auto text-[13px]">
        {shown.map((cli) => (
          <li key={cli.id} className="flex min-h-9 items-center gap-2 ps-3 pe-1.5">
            <CheckIcon className={cli.installed ? 'size-3.5 shrink-0 text-success' : 'invisible size-3.5 shrink-0'} aria-hidden />
            <span className={cli.installed ? 'font-medium' : 'text-muted-foreground'}>{cli.name}</span>
            <span className="ms-auto text-end text-xs text-muted-foreground">{!cli.installed && t('설치 안 됨', 'Not installed')}</span>
            {cli.custom ? (
              <>
                <Button size="xs" variant="ghost" onClick={() => setForm(cli.custom!)}>
                  {t('고치기', 'Edit')}
                </Button>
                <Button size="icon-xs" variant="ghost" aria-label={t('{0} 빼기', 'Remove {0}', [cli.name])} onClick={() => void act(removeCli(cli.name))}>
                  <Trash2Icon />
                </Button>
              </>
            ) : null}
          </li>
        ))}
      </ul>
      <Button size="sm" variant="outline" className="self-start" onClick={() => void act(Promise.resolve())}>
        {t('다시 찾기', 'Look again')}
      </Button>
      <form
        className="flex flex-col gap-3 border-t pt-4"
        onSubmit={(event) => {
          event.preventDefault();
          void act(saveCli(form), () => setForm(EMPTY));
        }}
      >
        <h3 className="text-[13px] font-semibold">{t('목록에 없는 CLI 등록', 'Add a CLI that is not listed')}</h3>
        <FormRow label={t('이름', 'Name')}>
          <Input value={form.name} onChange={(event) => setForm({ ...form, name: event.target.value })} />
        </FormRow>
        <FormRow label={t('ACP 명령', 'ACP command')} hint={t('Agent Client Protocol 로 여는 명령입니다. 이 방식을 지원하는 CLI 만 쓸 수 있습니다.', 'The command that starts the CLI as an Agent Client Protocol agent. Only CLIs that support it can be used.')} error={error}>
          <Input className="font-mono text-xs" placeholder="mycli acp" spellCheck={false} value={form.acp} onChange={(event) => setForm({ ...form, acp: event.target.value })} />
        </FormRow>
        <Button type="submit" size="sm" className="self-end" disabled={!form.name.trim() || !form.acp.trim()}>
          {t('등록', 'Add')}
        </Button>
      </form>
    </FormDialog>
  );
}
