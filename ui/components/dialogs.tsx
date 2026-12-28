'use client';

import { useState } from 'react';
import { CopyButton, Field, Note, Select } from '@/components/common';
import { notationName } from '@/components/Editor';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import { formatAddress } from '@/lib/address';
import { call, type Info } from '@/lib/api';
import { slug, uniqueName } from '@/lib/edit';
import { explain } from '@/lib/messages';
import { protocolNote } from '@/lib/protocol-text';
import { usePreferences } from '@/lib/preferences';
import { families, familyOf, MODBUS, type Protocol, useProtocols } from '@/lib/protocols';
import { AREAS, type Area, type BaseMap, type ImportPreview, type Notation, NOTATIONS, type Order, type Point, type Snapshot } from '@/lib/types';

const taken = (snapshot: Snapshot | null) => (id: string) => !!snapshot && (snapshot.maps.some((map) => map.id === id) || snapshot.brokenMaps.some((map) => map.id === id));
const emptyMap = (id: string, name: string, points: Point[], protocol: Protocol | undefined, notation: Notation = 'modicon'): BaseMap => {
  const common = { id, name, notation, unmapped: 'error' as const, points };
  return !protocol || protocol.family === MODBUS ? { ...common, order: 'ABCD' } : { ...common, notation: 'zero', family: protocol.family, order: protocol.order as Order };
};

/** 주소 체계 고르기. 만들 수 없는 것은 이유를 아래에 보여 준다. */
function FamilyField({ value, onChange, className }: { value: string; onChange: (family: string) => void; className?: string }) {
  const { t, language } = usePreferences();
  const all = families(useProtocols());
  const known = all.length ? all : [{ id: MODBUS, name: 'Modbus', ready: true, protocols: [] }];
  const chosen = known.find((family) => family.id === value)?.protocols.find((protocol) => protocol.support !== 'full' && protocol.note);
  const blocked = known.flatMap((family) => (family.ready ? [] : family.protocols));
  return (
    <div className={className}>
      <Field label={t('기기 종류', 'Kind of device')} hint={t('주소를 적는 방식이 달라집니다. 만든 뒤에는 바꿀 수 없습니다', 'Decides how addresses are written. It cannot be changed later')}>
        <Select value={value} onChange={onChange} options={known.map((family) => ({ value: family.id, label: family.ready ? family.name : `${family.name} — ${t('지원하지 않음', 'not supported')}`, disabled: !family.ready }))} />
      </Field>
      {chosen && <p className="mt-1.5 text-xs text-muted-foreground">{protocolNote(chosen, language)}</p>}
      {blocked.length > 0 && (
        <details className="mt-1.5 text-xs text-muted-foreground">
          <summary className="cursor-pointer">{t(`지원하지 않는 ${blocked.length}개와 이유`, `${blocked.length} not supported, and why`)}</summary>
          <ul className="mt-1 flex max-h-40 flex-col gap-1 overflow-y-auto">
            {blocked.map((protocol) => (
              <li key={protocol.id}>
                <span className="text-foreground">{protocol.name}</span>: {protocolNote(protocol, language)}
              </li>
            ))}
          </ul>
        </details>
      )}
    </div>
  );
}

interface Common {
  open: boolean;
  onClose: () => void;
  snapshot: Snapshot | null;
  onCreate: (map: BaseMap) => Promise<void>;
}

/** 열 때마다 새로 만들어 이전 입력이 남지 않게 한다. */
export function NewMapDialog(props: Common & { copyFrom: BaseMap | null }) {
  return props.open ? <NewMap {...props} /> : null;
}

function NewMap({ onClose, snapshot, copyFrom, onCreate }: Common & { copyFrom: BaseMap | null }) {
  const { t, language } = usePreferences();
  const [name, setName] = useState('');
  const [id, setId] = useState<string | null>(null);
  const [copy, setCopy] = useState<'empty' | 'copy'>('empty');
  const [error, setError] = useState<string | null>(null);
  const [family, setFamily] = useState(MODBUS);
  const protocol = useProtocols().find((protocol) => protocol.family === family);
  const finalId = id ?? slug(name, taken(snapshot));
  const create = () => {
    const map = copy === 'copy' && copyFrom ? { ...copyFrom, id: finalId, name: name.trim() } : emptyMap(finalId, name.trim(), [], protocol);
    onCreate(map).catch((error) => setError(explain(error, language)));
  };
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="max-h-[90vh] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>{t('새 맵', 'New map')}</DialogTitle>
        </DialogHeader>
        <form
          id="new-map"
          className="flex flex-col gap-3"
          onSubmit={(event) => {
            event.preventDefault();
            create();
          }}
        >
          <Field label={t('이름', 'Name')}>
            <Input autoFocus placeholder={t('예: ACME 전력량계 PM100', 'e.g. ACME power meter PM100')} value={name} onChange={(event) => setName(event.target.value)} />
          </Field>
          <Field label="ID" hint={t('파일 이름으로 쓰입니다. 영문 소문자, 숫자, -, _ 만 됩니다', 'Used as the file name. Lowercase letters, digits, - and _')}>
            <Input className="font-mono" value={finalId} onChange={(event) => setId(event.target.value)} />
          </Field>
          {copyFrom && (
            <Field label={t('내용', 'Contents')}>
              <Select
                value={copy}
                onChange={setCopy}
                options={[
                  { value: 'empty', label: t('빈 맵', 'Empty') },
                  { value: 'copy', label: t(`${copyFrom.name} 복제 (저장된 내용)`, `Copy of ${copyFrom.name} (as saved)`) },
                ]}
              />
            </Field>
          )}
          {copy === 'empty' && <FamilyField value={family} onChange={setFamily} />}
        </form>
        {error && <Note tone="error">{error}</Note>}
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            {t('취소', 'Cancel')}
          </Button>
          <Button type="submit" form="new-map" disabled={!name.trim() || !finalId}>
            {t('만들기', 'Create')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export function ImportDialog(props: Common & { target: BaseMap | null; onAppend: (points: Point[]) => void }) {
  return props.open ? <ImportCsv {...props} /> : null;
}

const FIELDS = ['address', 'name', 'type', 'area', 'scale', 'offset', 'unit', 'access', 'order', 'description'] as const;

function ImportCsv({ onClose, snapshot, onCreate, target, onAppend }: Common & { target: BaseMap | null; onAppend: (points: Point[]) => void }) {
  const { t, language } = usePreferences();
  const [file, setFile] = useState<{ name: string; bytes: number[] } | null>(null);
  const [notation, setNotation] = useState<Notation | ''>('');
  const [area, setArea] = useState<Area>('holding');
  const [family, setFamily] = useState(familyOf(target));
  const protocol = useProtocols().find((protocol) => protocol.family === family);
  const modbus = family === MODBUS;
  const [preview, setPreview] = useState<ImportPreview | null>(null);
  const [name, setName] = useState('');
  const [error, setError] = useState<string | null>(null);

  const read = async (bytes: number[], options: { notation: Notation | ''; area: Area; columns: Record<string, number> | null; family?: string }) => {
    try {
      setPreview(await call<ImportPreview>('import_csv', { bytes, options: { ...options, family: options.family ?? family, notation: options.notation || null } }));
      setError(null);
    } catch (error) {
      setPreview(null);
      setError(explain(error, language));
    }
  };
  const choose = async (picked: File | undefined) => {
    if (!picked) return;
    if (picked.size > 5 * 1024 * 1024) return setError(explain('the file is larger than 5 MB', language));
    const bytes = Array.from(new Uint8Array(await picked.arrayBuffer()));
    setFile({ name: picked.name, bytes });
    setName(picked.name.replace(/\.[^.]+$/, ''));
    await read(bytes, { notation, area, columns: null });
  };
  const fields = FIELDS.filter((field) => modbus || field !== 'area');
  const labels: Record<(typeof FIELDS)[number], string> = {
    address: t('주소', 'Address'),
    name: t('이름', 'Name'),
    type: t('타입', 'Type'),
    area: t('영역', 'Area'),
    scale: t('배율', 'Scale'),
    offset: t('오프셋', 'Offset'),
    unit: t('단위', 'Unit'),
    access: t('읽기/쓰기', 'Access'),
    order: t('순서', 'Order'),
    description: t('설명', 'Description'),
  };
  const points = preview?.points ?? [];
  const unique = (existing: Point[]) => {
    const out: Point[] = [];
    for (const point of points) out.push({ ...point, name: uniqueName([...existing, ...out], point.name) });
    return out;
  };
  const addressColumn = preview?.columns.address;

  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="max-h-[90vh] overflow-y-auto sm:max-w-3xl">
        <DialogHeader>
          <DialogTitle>{t('CSV 가져오기', 'Import CSV')}</DialogTitle>
          <DialogDescription>{t('엑셀 파일은 CSV 로 저장한 뒤 고르세요. 첫 줄은 열 이름이어야 합니다.', 'Save Excel files as CSV first. The first row must hold the column names.')}</DialogDescription>
        </DialogHeader>
        <input type="file" accept=".csv,.tsv,.txt" aria-label={t('CSV 파일', 'CSV file')} className="text-sm file:mr-3 file:rounded-md file:border file:border-input file:bg-transparent file:px-3 file:py-1" onChange={(event) => void choose(event.target.files?.[0])} />
        {file && preview && (
          <>
            <FamilyField
              value={family}
              onChange={(value) => {
                setFamily(value);
                void read(file.bytes, { notation, area, columns: preview.columns, family: value });
              }}
            />
            {modbus && (
            <div className="grid grid-cols-2 gap-3">
              <Field label={t('파일의 주소 표기', 'Address style in the file')} hint={addressColumn !== undefined ? t(`첫 주소: ${preview.sample[0]?.[addressColumn] ?? ''}`, `First address: ${preview.sample[0]?.[addressColumn] ?? ''}`) : undefined}>
                <Select
                  value={notation}
                  onChange={(value) => {
                    setNotation(value);
                    void read(file.bytes, { notation: value, area, columns: preview.columns });
                  }}
                  options={[{ value: '', label: t('규격서를 보고 고르세요', 'Check the datasheet and choose') }, ...NOTATIONS.map((value) => ({ value, label: notationName(value, t) }))]}
                />
              </Field>
              <Field label={t('영역 정보가 없을 때', 'When no area is given')}>
                <Select
                  value={area}
                  onChange={(value) => {
                    setArea(value);
                    void read(file.bytes, { notation, area: value, columns: preview.columns });
                  }}
                  options={AREAS}
                />
              </Field>
            </div>
            )}
            <div className="grid grid-cols-5 gap-2">
              {fields.map((field) => (
                <Field key={field} label={labels[field]}>
                  <Select
                    value={String(preview.columns[field] ?? '')}
                    onChange={(value) => {
                      const { [field]: _, ...rest } = preview.columns;
                      void read(file.bytes, { notation, area, columns: value === '' ? rest : { ...rest, [field]: Number(value) } });
                    }}
                    options={[{ value: '', label: t('없음', 'None') }, ...preview.headers.map((header, index) => ({ value: String(index), label: header || `${index + 1}` }))]}
                  />
                </Field>
              ))}
            </div>
            {(notation || !modbus) && (
              <div className="max-h-52 overflow-auto rounded-lg border text-[13px]">
                <table className="w-full text-left">
                  <tbody>
                    {points.slice(0, 200).map((point, index) => (
                      <tr key={index} className="border-b border-border/60">
                        <td className="px-2 py-0.5 font-mono">{point.at ?? formatAddress(point.area, point.address, 'modicon')}</td>
                        <td className="px-2 py-0.5">{point.name}</td>
                        <td className="px-2 py-0.5 font-mono">{point.type}</td>
                        <td className="px-2 py-0.5 font-mono">{point.scale ?? 1}</td>
                        <td className="px-2 py-0.5">{point.unit}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
            {preview.skipped.length > 0 && (
              <Note>
                {t(`${preview.skipped.length}줄을 읽지 못했습니다. `, `${preview.skipped.length} rows were skipped. `)}
                {preview.skipped.slice(0, 5).map((row) => t(`${row.line}행: ${explain(row.reason, 'ko')}`, `Line ${row.line}: ${row.reason}`)).join(' · ')}
              </Note>
            )}
            <Field label={t('새 맵 이름', 'New map name')} className="w-72">
              <Input value={name} onChange={(event) => setName(event.target.value)} />
            </Field>
          </>
        )}
        {error && <Note tone="error">{error}</Note>}
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            {t('취소', 'Cancel')}
          </Button>
          {target && (
            <Button variant="outline" disabled={!points.length || familyOf(target) !== family} onClick={() => onAppend(unique(target.points))}>
              {t(`${target.name} 에 추가`, `Add to ${target.name}`)}
            </Button>
          )}
          <Button
            disabled={!points.length || !name.trim()}
            onClick={() => onCreate(emptyMap(slug(name, taken(snapshot)), name.trim(), unique([]), protocol, notation || 'modicon')).catch((error) => setError(explain(error, language)))}
          >
            {t(`항목 ${points.length}개로 새 맵 만들기`, `Create a map with ${points.length} points`)}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

export function McpDialog({ open, onClose, info }: { open: boolean; onClose: () => void; info: Info }) {
  const { t } = usePreferences();
  const command = `claude mcp add fieldmock -- "${info.executable}" mcp`;
  const config = JSON.stringify({ mcpServers: { fieldmock: { command: info.executable, args: ['mcp'] } } }, null, 2);
  return (
    <Dialog open={open} onOpenChange={(open) => !open && onClose()}>
      <DialogContent className="sm:max-w-xl">
        <DialogHeader>
          <DialogTitle>{t('AI 연결 (MCP)', 'Connect AI (MCP)')}</DialogTitle>
          <DialogDescription>
            {t(
              '연결하면 AI 가 규격서를 읽어 맵을 만들고, 변형과 비교까지 실행할 수 있습니다. 맵과 기기 삭제는 앱에서만 됩니다.',
              'Once connected, an AI can build maps from a datasheet, create variants and compare them. Maps and devices can only be deleted in the app.',
            )}
          </DialogDescription>
        </DialogHeader>
        {[
          ['Claude Code', command],
          [t('다른 MCP 클라이언트의 설정 파일', 'Settings file of other MCP clients'), config],
        ].map(([label, text]) => (
          <div key={label} className="flex min-w-0 flex-col gap-1.5">
            <div className="flex items-center justify-between text-sm">
              {label}
              <CopyButton text={text!} />
            </div>
            <pre className="overflow-x-auto rounded-lg bg-muted p-3 font-mono text-xs select-text">{text}</pre>
          </div>
        ))}
        <p className="text-xs text-muted-foreground">{t('이 앱이 열려 있는 동안 지금 폴더에 연결됩니다.', 'It works on the current folder while this app is open.')}</p>
      </DialogContent>
    </Dialog>
  );
}
