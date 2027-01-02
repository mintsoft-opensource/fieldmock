import { useState } from 'react';
import { FormDialog, FormRow, Pages, Select } from '@/components/common';
import { notationName } from '@/components/Editor';
import { Button } from '@/components/ui/button';
import { Switch } from '@/components/ui/switch';
import { type Info, show } from '@/lib/api';
import { type Language, LANGUAGES } from '@/lib/i18n';
import { usePreferences, ZOOMS } from '@/lib/preferences';
import { keepNotation, keepOrder, keepResume, readNotation, readOrder, readResume } from '@/lib/settings';
import { NOTATIONS, ORDERS } from '@/lib/types';

export function SettingsDialog({ info, onClose, onFolder, onClis, fail }: { info: Info; onClose: () => void; onFolder: () => void; onClis: () => void; fail: (error: unknown) => void }) {
  const { t, language, theme, zoom, setLanguage, setTheme, setZoom } = usePreferences();
  const [chosen, setChosen] = useState('screen');
  const [resume, setResume] = useState(readResume);
  const [notation, setNotation] = useState(readNotation);
  const [order, setOrder] = useState(readOrder);
  const pages = [
    { id: 'screen', name: t('화면', 'Appearance') },
    { id: 'folder', name: t('작업 폴더', 'Working folder') },
    { id: 'map', name: t('새 맵', 'New map') },
    { id: 'ai', name: 'AI' },
    { id: 'about', name: t('앱 정보', 'About') },
  ];
  const open = (what: Parameters<typeof show>[0]) => void show(what).catch(fail);

  return (
    <FormDialog title={t('설정', 'Settings')} className="h-[440px] sm:max-w-3xl" onClose={onClose} footer={<Button onClick={onClose}>{t('닫기', 'Close')}</Button>}>
      <Pages label={t('설정', 'Settings')} pages={pages} chosen={chosen} onChoose={setChosen}>
        {chosen === 'screen' && (
          <>
            <FormRow label={t('언어', 'Language')}>
              <Select value={language} onChange={setLanguage} options={Object.entries(LANGUAGES).map(([value, label]) => ({ value: value as Language, label }))} />
            </FormRow>
            <FormRow label={t('테마', 'Theme')}>
              <Select
                value={theme}
                onChange={setTheme}
                options={[
                  { value: 'system', label: t('시스템 설정', 'System') },
                  { value: 'light', label: t('밝게', 'Light') },
                  { value: 'dark', label: t('어둡게', 'Dark') },
                ]}
              />
            </FormRow>
            <FormRow label={t('화면 크기', 'Screen size')}>
              <Select value={String(zoom)} onChange={(value) => setZoom(Number(value))} options={ZOOMS.map((value) => ({ value: String(value), label: `${value}%` }))} />
            </FormRow>
          </>
        )}
        {chosen === 'folder' && (
          <>
            <FormRow as="div" label={t('지금 폴더', 'Current folder')} hint={t('맵과 서버 설정이 이 폴더에 파일로 저장됩니다.', 'Maps and server settings are stored as files in this folder.')}>
              <span className="pt-1.5 break-all select-text">
                <bdi dir="ltr">{info.workspace}</bdi>
              </span>
              <span className="flex flex-wrap gap-2 py-1">
                <Button size="sm" variant="outline" onClick={() => open('folder')}>
                  {t('폴더 보기', 'Show folder')}
                </Button>
                <Button size="sm" variant="outline" onClick={onFolder}>
                  {t('다른 폴더 열기', 'Open another folder')}
                </Button>
              </span>
            </FormRow>
            <FormRow label={t('서버 자동 실행', 'Start servers')} hint={t('앱을 켜거나 폴더를 열면 지난번에 켜 둔 서버를 함께 실행합니다.', 'Starts the servers that ran last time when the app or the folder opens.')}>
              <span className="flex h-9 items-center">
                <Switch
                  checked={resume}
                  aria-label={t('서버 자동 실행', 'Start servers')}
                  onCheckedChange={(on) => {
                    setResume(on);
                    keepResume(on);
                  }}
                />
              </span>
            </FormRow>
          </>
        )}
        {chosen === 'map' && (
          <>
            <p className="text-muted-foreground">{t('새로 만드는 빈 Modbus 맵에 쓰입니다. 이미 있는 맵은 맵 설정에서 바꿉니다.', 'Used for new empty Modbus maps. Change existing maps in their map settings.')}</p>
            <FormRow label={t('주소 표기', 'Address style')}>
              <Select
                value={notation}
                onChange={(value) => {
                  setNotation(value);
                  keepNotation(value);
                }}
                options={NOTATIONS.map((value) => ({ value, label: notationName(value, t) }))}
              />
            </FormRow>
            <FormRow label={t('32·64비트 순서', '32/64-bit order')}>
              <Select
                value={order}
                onChange={(value) => {
                  setOrder(value);
                  keepOrder(value);
                }}
                options={ORDERS}
              />
            </FormRow>
          </>
        )}
        {chosen === 'ai' && (
          <FormRow as="div" label="AI CLI" hint={t('AI에게 맡기기에서 부를 명령을 확인하고 직접 등록합니다.', 'Check which commands Ask AI can use and add your own.')}>
            <span>
              <Button size="sm" variant="outline" onClick={onClis}>
                {t('CLI 관리', 'Manage CLIs')}
              </Button>
            </span>
          </FormRow>
        )}
        {chosen === 'about' && (
          <>
            <FormRow as="div" label={t('버전', 'Version')}>
              <span className="digits pt-1.5 select-text">FieldMock {info.version}</span>
            </FormRow>
            <FormRow as="div" label={t('새 버전', 'Updates')} hint={t('브라우저에서 릴리즈 목록을 엽니다. 앱이 스스로 확인하거나 받지는 않습니다.', 'Opens the list of releases in the browser. The app does not check or download by itself.')}>
              <span>
                <Button size="sm" variant="outline" onClick={() => open('releases')}>
                  {t('릴리즈 보기', 'View releases')}
                </Button>
              </span>
            </FormRow>
            <FormRow as="div" label={t('라이선스', 'Licenses')} hint="Apache-2.0 © MintSoft">
              <span>
                <Button size="sm" variant="outline" onClick={() => open('licenses')}>
                  {t('오픈소스 라이선스 보기', 'View open source licenses')}
                </Button>
              </span>
            </FormRow>
          </>
        )}
      </Pages>
    </FormDialog>
  );
}
