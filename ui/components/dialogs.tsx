'use client';

import { cn } from 'cn';
import { FileSpreadsheetIcon } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { CommitInput, Field, FormDialog, Note, Select } from '@/components/common';
import { notationName } from '@/components/Editor';
import { ProtocolPicker } from '@/components/ProtocolPicker';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { Input } from '@/components/ui/input';
import { Textarea } from '@/components/ui/textarea';
import { formatAddress } from '@/lib/address';
import { call, readTable, watchDrops } from '@/lib/api';
import { slug, uniqueName } from '@/lib/edit';
import { explain } from '@/lib/messages';
import { usePreferences } from '@/lib/preferences';
import { DEFAULT_PROTOCOL, familyOf, MODBUS, type Protocol, useProtocols } from '@/lib/protocols';
import { readNotation, readOrder } from '@/lib/settings';
import { AREAS, type Area, type BaseMap, type ImportPreview, type Notation, NOTATIONS, type Order, type Point, type Snapshot } from '@/lib/types';

const taken = (snapshot: Snapshot | null) => (id: string) => !!snapshot && (snapshot.maps.some((map) => map.id === id) || snapshot.brokenMaps.some((map) => map.id === id));
const emptyMap = (id: string, name: string, points: Point[], protocol: Protocol | undefined, notation: Notation = readNotation(), order: Order = readOrder()): BaseMap => {
  const common = { id, name, notation, unmapped: 'error' as const, points };
  return !protocol || protocol.family === MODBUS ? { ...common, order } : { ...common, notation: 'zero', family: protocol.family, order: protocol.order as Order };
};

interface Common {
  open: boolean;
  onClose: () => void;
  snapshot: Snapshot | null;
  /** 고른 프로토콜은 이 맵의 기기를 추가할 때 먼저 제안한다 */
  onCreate: (map: BaseMap, protocol?: string) => Promise<void>;
}

/** 열 때마다 새로 만들어 이전 입력이 남지 않게 한다. */
export function NewMapDialog(props: Common & { copyFrom: BaseMap | null }) {
  return props.open ? <NewMap {...props} /> : null;
}

function NewMap({ onClose, snapshot, copyFrom, onCreate }: Common & { copyFrom: BaseMap | null }) {
  const { t, language } = usePreferences();
  const protocols = useProtocols();
  const [name, setName] = useState('');
  const [description, setDescription] = useState('');
  const [id, setId] = useState<string | null>(null);
  const [copy, setCopy] = useState('empty');
  const [samples, setSamples] = useState<BaseMap[]>([]);
  useEffect(() => void call<{ maps: BaseMap[] }>('sample_maps').then(({ maps }) => setSamples(maps), () => {}), []);
  const sample = samples.find((map) => `sample:${map.id}` === copy);
  const [error, setError] = useState<string | null>(null);
  const [chosen, setChosen] = useState(DEFAULT_PROTOCOL);
  const protocol = protocols.find((protocol) => protocol.id === chosen);
  const finalId = id ?? slug(name, taken(snapshot));
  const blocked = copy === 'empty' && !!protocol && !protocol.ready;
  const create = () => {
    const map = sample ? { ...sample, id: finalId, name: name.trim() } : copy === 'copy' && copyFrom ? { ...copyFrom, id: finalId, name: name.trim() } : emptyMap(finalId, name.trim(), [], protocol);
    onCreate({ ...map, description: description.trim() || map.description }, copy === 'empty' ? chosen : undefined).catch((error) => setError(explain(error, language)));
  };
  return (
    <FormDialog
      title={t('새 맵', 'New map')}
      className="sm:max-w-3xl"
      onClose={onClose}
      footer={
        <>
          {error && <p className="min-w-0 flex-1 text-[13px] break-words text-destructive" role="alert">{error}</p>}
          <Button variant="outline" onClick={onClose}>
            {t('취소', 'Cancel')}
          </Button>
          <Button type="submit" form="new-map" disabled={!name.trim() || !finalId || blocked}>
            {t('만들기', 'Create')}
          </Button>
        </>
      }
    >
      <form
        id="new-map"
        className="flex flex-col gap-3"
        onSubmit={(event) => {
          event.preventDefault();
          if (name.trim() && finalId && !blocked) create();
        }}
      >
        <Field label={t('이름', 'Name')}>
          <Input autoFocus placeholder={t('예: ACME 전력량계 PM100', 'e.g. ACME power meter PM100')} value={name} onChange={(event) => setName(event.target.value)} />
        </Field>
        <p className="flex items-center gap-2 text-xs text-muted-foreground">
          {id === null ? (
            <>
              <span className="font-mono">maps/{finalId}.yaml</span>
              <button type="button" className="rounded-sm font-medium text-foreground underline decoration-input underline-offset-2 outline-none hover:decoration-foreground focus-visible:ring-2 focus-visible:ring-ring" onClick={() => setId(finalId)}>
                {t('파일 이름 바꾸기', 'Change the file name')}
              </button>
            </>
          ) : (
            <>
              <span className="font-mono">maps/</span>
              <Input className="h-7 w-56 font-mono" aria-label={t('파일 이름', 'File name')} value={id} onChange={(event) => setId(event.target.value)} />
              {t('영문 소문자, 숫자, -, _', 'Lowercase letters, digits, - and _')}
            </>
          )}
        </p>
        <Field label={t('내용', 'Contents')}>
          <Select
            value={copy}
            onChange={(next) => {
              const from = samples.find((map) => `sample:${map.id}` === next);
              // 이름을 직접 적지 않았으면 예시의 이름을 따른다
              if (!name.trim() || name === sample?.name) setName(from?.name ?? '');
              setCopy(next);
            }}
            options={[
              { value: 'empty', label: t('빈 맵', 'Empty') },
              ...samples.map((map) => ({ value: `sample:${map.id}`, label: map.name })),
              ...(copyFrom ? [{ value: 'copy', label: t('{0} 복제 (저장된 내용)', 'Copy of {0} (as saved)', [copyFrom.name]) }] : []),
            ]}
          />
        </Field>
        <Field label={t('설명 메모', 'Notes')}>
          <Textarea className="max-h-40 text-[13px] md:text-[13px]" placeholder={sample?.description ?? (copy === 'copy' ? copyFrom?.description : undefined) ?? t('어떤 기기의 맵인지, 주소는 어디서 왔는지 적어 두세요', 'What device this is and where the addresses come from')} value={description} onChange={(event) => setDescription(event.target.value)} />
        </Field>
        {copy === 'empty' && (
          <div className="flex flex-col gap-1">
            <p className="text-xs text-muted-foreground">{t('흉내 낼 기기의 프로토콜. 주소를 적는 방식이 정해지며 만든 뒤에는 바꿀 수 없습니다', 'Protocol of the device. It decides how addresses are written and cannot be changed later')}</p>
            <ProtocolPicker value={chosen} onChange={(protocol) => setChosen(protocol.id)} />
          </div>
        )}
      </form>
    </FormDialog>
  );
}

export function ImportDialog(props: Common & { target: BaseMap | null; onAppend: (points: Point[]) => void }) {
  return props.open ? <ImportFile {...props} /> : null;
}

const FIELDS = ['address', 'name', 'type', 'area', 'scale', 'offset', 'unit', 'access', 'order', 'description', 'length', 'byte', 'bits', 'value'] as const;
const EXPORTED = new Set<string>(['length', 'byte', 'bits', 'value']);
const MAX_BYTES = 20 * 1024 * 1024;

const base64 = (file: File) =>
  new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result).split(',')[1] ?? '');
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });

interface ImportOptions {
  notation: Notation | '';
  area: Area;
  columns: Record<string, number> | null;
  family: string;
  sheet: string | null;
  header: number | null;
}

function ImportFile({ onClose, snapshot, onCreate, target, onAppend }: Common & { target: BaseMap | null; onAppend: (points: Point[]) => void }) {
  const { t, language } = usePreferences();
  const [file, setFile] = useState<{ name: string; data: string } | null>(null);
  const [notation, setNotation] = useState<Notation | ''>('');
  const [area, setArea] = useState<Area>('holding');
  const [family, setFamily] = useState(familyOf(target));
  const protocols = useProtocols();
  const [chosen, setChosen] = useState<string | null>(null);
  const [picking, setPicking] = useState(false);
  const protocol = protocols.find((protocol) => protocol.id === chosen) ?? protocols.find((protocol) => protocol.family === family);
  const modbus = family === MODBUS;
  const [preview, setPreview] = useState<ImportPreview | null>(null);
  const [name, setName] = useState('');
  const [error, setError] = useState<string | null>(null);

  const [over, setOver] = useState(false);
  const [reading, setReading] = useState(false);
  const turn = useRef(0);
  const asked = useRef<ImportOptions | null>(null);

  /** 바꾼 것만 넘긴다. 파일을 새로 고르면 시트·줄·열을 처음부터 찾는다 */
  const read = async (data: string, changes: Partial<ImportOptions>): Promise<ImportPreview | null> => {
    const shown: ImportOptions = { notation, area, family, columns: preview?.columns ?? null, sheet: preview?.sheet ?? null, header: preview?.header ?? null };
    // 읽는 중에 또 바꾸면 앞서 바꾼 것에 더한다
    const options = { ...(asked.current ?? shown), ...changes };
    asked.current = options;
    const mine = ++turn.current;
    setReading(true);
    try {
      const next = await call<ImportPreview>('import_file', { data, options: { ...options, notation: options.notation || null } });
      if (mine !== turn.current) return null;
      // 화면의 선택과 읽은 항목이 어긋나지 않게 함께 바꾼다
      setPreview(next);
      setNotation(options.notation);
      setArea(options.area);
      setFamily(options.family);
      setError(null);
      return next;
    } catch (error) {
      // 고른 행이 비었을 때처럼 다시 고를 수 있게 앞의 미리보기는 남긴다
      if (mine !== turn.current) return null;
      setError(explain(error, language));
      return null;
    } finally {
      if (mine === turn.current) {
        asked.current = null;
        setReading(false);
      }
    }
  };
  const choose = async (picked: File | undefined) => {
    if (!picked) return;
    if (picked.size > MAX_BYTES) return setError(explain('the file is larger than 20 MB', language));
    await start(picked.name, await base64(picked));
  };
  const start = async (file: string, data: string) => {
    setFile({ name: file, data });
    setPreview(null);
    setName(file.replace(/\.[^.]+$/, ''));
    // 앞 파일의 주소 표기를 이 파일에 쓰면 주소가 밀린다
    const fresh = { notation: '', columns: null, sheet: null, header: null } as const;
    const first = await read(data, fresh);
    const settings = first?.settings;
    if (!settings) return;
    // FieldMock 이 내보낸 파일이면 적힌 설정을 그대로 쓴다
    setName(settings.name);
    setNotation(settings.notation);
    if (settings.family === family) return;
    setChosen(null);
    await read(data, { ...fresh, family: settings.family, notation: settings.notation });
  };
  const latest = useRef({ start, language });
  useEffect(() => {
    latest.current = { start, language };
  });
  // 앱에서는 끌어다 놓은 파일의 경로가 온다
  useEffect(() => {
    const watching = watchDrops(setOver, ([path]) => {
      if (!path) return;
      const { start, language } = latest.current;
      readTable(path).then(({ name, data }) => start(name, data), (error) => setError(explain(error, language)));
    });
    return () => void watching.then((stop) => stop(), () => {});
  }, []);
  // 내보낸 파일에만 있는 열은 있을 때만 보인다
  const fields = FIELDS.filter((field) => (field === 'area' ? modbus : !EXPORTED.has(field) || preview?.columns[field] !== undefined));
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
    length: t('길이(바이트)', 'Length (bytes)'),
    byte: t('바이트 위치', 'Byte position'),
    bits: t('비트', 'Bits'),
    value: t('값', 'Value'),
  };
  const points = preview?.points ?? [];
  const unique = (existing: Point[]) => {
    const out: Point[] = [];
    for (const point of points) out.push({ ...point, name: uniqueName([...existing, ...out], point.name) });
    return out;
  };
  const addressColumn = preview?.columns.address;

  return (
    <FormDialog
      title={t('파일에서 가져오기', 'Import from a file')}
      description={t('엑셀이나 CSV 로 된 메모리 맵의 표를 읽습니다.', 'Reads the table of a memory map from an Excel or CSV file.')}
      className="sm:max-w-3xl"
      onClose={onClose}
      footer={
        <>
          <Button variant="outline" onClick={onClose}>
            {t('취소', 'Cancel')}
          </Button>
          {target && (
            <Button variant="outline" disabled={reading || !points.length || familyOf(target) !== family} onClick={() => onAppend(unique(target.points))}>
              {t('{0} 에 추가', 'Add to {0}', [target.name])}
            </Button>
          )}
          <Button
            disabled={reading || !points.length || !name.trim() || !protocol?.ready}
            onClick={() => onCreate({ ...emptyMap(slug(name, taken(snapshot)), name.trim(), unique([]), protocol, notation || 'modicon', 'ABCD'), ...(preview?.settings && { order: preview.settings.order, order16: preview.settings.order16, unmapped: preview.settings.unmapped, description: preview.settings.description || undefined }) }, chosen ?? undefined).catch((error) => setError(explain(error, language)))}
          >
            {t('항목 {0}개로 새 맵 만들기', 'Create a map with {0} points', [points.length])}
          </Button>
        </>
      }
    >
        <label
          className={cn('flex cursor-pointer items-center gap-3 rounded-xl border border-dashed border-input bg-card px-4 py-3 text-[13px] outline-none hover:border-foreground/35 has-focus-visible:ring-2 has-focus-visible:ring-ring', over && 'border-primary bg-primary/8')}
        >
          <FileSpreadsheetIcon className="size-5 shrink-0 text-muted-foreground" aria-hidden />
          <span className="min-w-0 flex-1">
            <span className="block truncate font-medium">{file?.name ?? t('파일을 고르거나 여기에 끌어다 놓으세요', 'Choose a file or drop it here')}</span>
            <span className="block text-xs text-muted-foreground">{t('엑셀(xlsx, xls, ods)과 CSV, 20MB 까지', 'Excel (xlsx, xls, ods) and CSV, up to 20 MB')}</span>
          </span>
          {reading && <span className="text-xs text-muted-foreground" role="status">{t('읽는 중…', 'Reading…')}</span>}
          <input type="file" className="sr-only" accept=".xlsx,.xlsm,.xlsb,.xls,.ods,.csv,.tsv,.txt" aria-label={t('가져올 파일', 'File to import')} onClick={(event) => (event.currentTarget.value = '')} onChange={(event) => void choose(event.target.files?.[0])} />
        </label>
        {file && preview && (
          <>
            <div className="flex items-center gap-2 text-[13px]">
              <span className="text-muted-foreground">{t('프로토콜', 'Protocol')}</span>
              <span className="font-medium">{protocol?.name}</span>
              <Button type="button" size="sm" variant="outline" onClick={() => setPicking(!picking)}>
                {picking ? t('접기', 'Close') : t('바꾸기', 'Change')}
              </Button>
            </div>
            {picking && (
              <ProtocolPicker
                autoFocus
                value={protocol?.id ?? ''}
                onChange={(next) => {
                  void read(file.data, { family: next.family }).then((done) => done && setChosen(next.id));
                }}
              />
            )}
            <div className="grid grid-cols-2 gap-3">
              {preview.sheets.length > 1 && (
                <Field label={t('시트', 'Sheet')}>
                  <Select value={preview.sheet ?? ''} options={preview.sheets} onChange={(sheet) => void read(file.data, { sheet, header: null, columns: null })} />
                </Field>
              )}
              <Field label={t('열 이름이 있는 행', 'Row with the column names')}>
                <CommitInput className="h-9 w-full rounded-lg border border-input bg-field px-2.5 text-[13px]" inputMode="numeric" value={String(preview.header)} onCommit={(text) => (/^[1-9]\d{0,6}$/.test(text.trim()) ? void read(file.data, { header: Number(text), columns: null }) : false)} />
              </Field>
            </div>
            {modbus && (
            <div className="grid grid-cols-2 gap-3">
              <Field label={t('파일의 주소 표기', 'Address style in the file')} hint={addressColumn !== undefined ? t('첫 주소: {0}', 'First address: {0}', [preview.sample[0]?.[addressColumn] ?? '']) : undefined}>
                <Select
                  value={notation}
                  onChange={(value) => {
                    void read(file.data, { notation: value });
                  }}
                  options={[{ value: '', label: t('규격서를 보고 고르세요', 'Check the datasheet and choose') }, ...NOTATIONS.map((value) => ({ value, label: notationName(value, t) }))]}
                />
              </Field>
              <Field label={t('영역 정보가 없을 때', 'When no area is given')}>
                <Select
                  value={area}
                  onChange={(value) => {
                    void read(file.data, { area: value });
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
                      void read(file.data, { columns: value === '' ? rest : { ...rest, [field]: Number(value) } });
                    }}
                    options={[{ value: '', label: t('없음', 'None') }, ...preview.headers.map((header, index) => ({ value: String(index), label: header || `${index + 1}` }))]}
                  />
                </Field>
              ))}
            </div>
            {(notation || !modbus) && (
              <div className="max-h-52 shrink-0 overflow-auto rounded-lg border text-[13px]">
                <table className="w-full text-start">
                  <tbody>
                    {points.slice(0, 200).map((point, index) => (
                      <tr key={index} className="border-b border-border/70 last:border-b-0">
                        <td className="digits px-2.5 py-1">{point.at ?? formatAddress(point.area, point.address, 'modicon')}</td>
                        <td className="px-2.5 py-1 font-medium">{point.name}</td>
                        <td className="digits px-2.5 py-1">{point.type}</td>
                        <td className="digits px-2.5 py-1">{point.scale ?? 1}</td>
                        <td className="px-2 py-0.5">{point.unit}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
            {preview.skipped.length > 0 && (
              <Note>
                {t('{0}줄을 읽지 못했습니다. ', '{0} rows were skipped. ', [preview.skipped.length])}
                {preview.skipped.slice(0, 5).map((row) => t('{0}행: {1}', 'Line {0}: {1}', [row.line, explain(row.reason, language)])).join(' · ')}
              </Note>
            )}
            <Field label={t('새 맵 이름', 'New map name')} className="w-72">
              <Input value={name} onChange={(event) => setName(event.target.value)} />
            </Field>
          </>
        )}
        {error && <Note tone="error">{error}</Note>}
    </FormDialog>
  );
}
