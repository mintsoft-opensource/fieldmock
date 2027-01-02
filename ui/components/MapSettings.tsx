'use client';

import { CopyPlusIcon, DownloadIcon, SaveIcon, Trash2Icon } from 'lucide-react';
import { useState } from 'react';
import { CommitInput, FormDialog, FormRow, Note, Select } from '@/components/common';
import { notationName } from '@/components/Editor';
import { Button } from '@/components/ui/button';
import { call, saveFile } from '@/lib/api';
import { explain } from '@/lib/messages';
import { usePreferences } from '@/lib/preferences';
import { familyOf, MODBUS, useProtocols } from '@/lib/protocols';
import { type BaseMap, NOTATIONS, ORDERS, ORDERS16 } from '@/lib/types';

/** 맵 하나의 설정과 복제·삭제. 고친 설정은 항목과 함께 저장한다 */
export function MapSettings({ id, map, editable, savable, onChange, onSave, onDuplicate, onDelete, onClose }: { id: string; /** 만들 수 없는 맵이면 null */ map: BaseMap | null; editable: boolean; savable: boolean; onChange: (fields: Partial<BaseMap>) => void; onSave: () => void; onDuplicate: () => void; onDelete: () => void; onClose: () => void }) {
  const { t, language } = usePreferences();
  const [exported, setExported] = useState<{ tone: 'info' | 'error'; text: string } | null>(null);
  const modbus = familyOf(map) === MODBUS;
  const memory = modbus || !!useProtocols().find((protocol) => protocol.family === familyOf(map))?.memory;
  const save = async (format: 'xlsx' | 'csv') => {
    setExported(null);
    try {
      const { data } = await call<{ data: string }>('export_map', { map, format, korean: language === 'ko' });
      const path = await saveFile(`${map!.name.replace(/[\\/:*?"<>|]/g, '_').trim() || id}.${format}`, data);
      if (path) setExported({ tone: 'info', text: t('저장했습니다: {0}', 'Saved to {0}', [path]) });
    } catch (error) {
      setExported({ tone: 'error', text: explain(error, language) });
    }
  };
  return (
    <FormDialog
      className="sm:max-w-xl"
      title={t('맵 설정', 'Map settings')}
      description={`maps/${id}.yaml`}
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" className="-ms-3.5 text-destructive hover:text-destructive" onClick={onDelete}>
            <Trash2Icon />
            {t('맵 삭제', 'Delete map')}
          </Button>
          <Button variant="outline" className="me-auto" disabled={!map} onClick={onDuplicate}>
            <CopyPlusIcon />
            {t('복제하기', 'Duplicate')}
          </Button>
          <Button variant="outline" onClick={onClose}>
            {t('닫기', 'Close')}
          </Button>
          {editable && (
            <Button disabled={!savable} onClick={onSave}>
              <SaveIcon />
              {t('저장', 'Save')}
            </Button>
          )}
        </>
      }
    >
      {map && (
        <>
          <FormRow label={t('이름', 'Name')}>
            <CommitInput className="boxed" disabled={!editable} value={map.name} onCommit={(name) => void (name.trim() && onChange({ name: name.trim() }))} />
          </FormRow>
          {modbus && (
            <FormRow label={t('주소 표기', 'Address style')}>
              <Select disabled={!editable} value={map.notation} options={NOTATIONS.map((value) => ({ value, label: notationName(value, t) }))} onChange={(notation) => onChange({ notation })} />
            </FormRow>
          )}
          {memory && (
            <>
              <FormRow label={t('32·64비트 순서', '32/64-bit order')}>
                <Select disabled={!editable} value={map.order} options={ORDERS} onChange={(order) => onChange({ order })} />
              </FormRow>
              <FormRow label={t('16비트 순서', '16-bit order')}>
                <Select disabled={!editable} value={map.order16 ?? 'AB'} options={ORDERS16} onChange={(order16) => onChange({ order16 })} />
              </FormRow>
              <FormRow label={t('없는 주소를 읽으면', 'Unmapped addresses')}>
                <Select
                  disabled={!editable}
                  value={map.unmapped}
                  options={[
                    { value: 'error', label: modbus ? t('오류 응답 (02)', 'Error reply (02)') : t('오류 응답', 'Error reply') },
                    { value: 'zero', label: t('0 으로 응답', 'Reply with 0') },
                  ]}
                  onChange={(unmapped) => onChange({ unmapped })}
                />
              </FormRow>
            </>
          )}
          <FormRow as="div" label={t('내보내기', 'Export')} hint={t('엑셀 파일은 다시 가져오면 같은 맵이 됩니다. CSV 에는 맵 설정이 들어가지 않습니다.', 'Importing the Excel file again gives the same map. CSV leaves out the map settings.')}>
            <span className="flex gap-2">
              <Button variant="outline" onClick={() => void save('xlsx')}>
                <DownloadIcon />
                {t('엑셀', 'Excel')}
              </Button>
              <Button variant="outline" onClick={() => void save('csv')}>
                <DownloadIcon />
                CSV
              </Button>
            </span>
          </FormRow>
          {exported && <Note tone={exported.tone}>{exported.text}</Note>}
        </>
      )}
    </FormDialog>
  );
}
