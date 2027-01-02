'use client';

import { cn } from 'cn';
import { CheckIcon, CopyIcon, InfoIcon, PauseIcon, TriangleAlertIcon } from 'lucide-react';
import { useState } from 'react';
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '@/components/ui/alert-dialog';
import { Button } from '@/components/ui/button';
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog';
import { NativeSelect, NativeSelectOption } from '@/components/ui/native-select';
import { composing } from '@/lib/keys';
import { usePreferences } from '@/lib/preferences';
import type { Device } from '@/lib/types';

export function Field({ label, hint, fix, children, className }: { label: string; hint?: string; /** 문제를 누르면 찾아가는 칸의 이름 */ fix?: string; children: React.ReactNode; className?: string }) {
  return (
    <label data-fix={fix} className={cn('flex min-w-0 flex-col gap-1 text-xs text-muted-foreground', className)}>
      <span className="font-medium">{label}</span>
      <span className="text-foreground">{children}</span>
      {hint && <span className="leading-4">{hint}</span>}
    </label>
  );
}

export function Select<T extends string>({
  value,
  options,
  onChange,
  className,
  ...props
}: {
  value: T;
  options: readonly (T | { value: T; label: string; disabled?: boolean })[];
  onChange: (value: T) => void;
  className?: string;
  'aria-label'?: string;
  disabled?: boolean;
}) {
  return (
    <NativeSelect className={cn('w-full', className)} value={value} onChange={(event) => onChange(event.target.value as T)} {...props}>
      {options.map((option) => {
        const { value, label, disabled } = typeof option === 'string' ? { value: option, label: option, disabled: false } : option;
        return (
          <NativeSelectOption key={value} value={value} disabled={disabled}>
            {label}
          </NativeSelectOption>
        );
      })}
    </NativeSelect>
  );
}

/** 입력하는 동안은 화면에만 두고, 벗어나거나 Enter 를 누르면 넘긴다. onCommit 이 false 를 돌려주면 입력을 남겨 고치게 하고, Escape 로 원래 값으로 되돌린다. */
export function CommitInput({
  value,
  onCommit,
  className,
  ...props
}: Omit<React.ComponentProps<'input'>, 'value' | 'onChange'> & { value: string; onCommit: (value: string) => boolean | void }) {
  const [draft, setDraft] = useState<string | null>(null);
  const [rejected, setRejected] = useState(false);
  const commit = () => {
    const refused = draft !== null && draft !== value && onCommit(draft) === false;
    setRejected(refused);
    if (!refused) setDraft(null);
  };
  return (
    <input
      autoComplete="off"
      spellCheck={false}
      {...props}
      {...(rejected && { 'aria-invalid': true, 'data-rejected': '' })}
      className={cn('cell', className, rejected && 'border-destructive text-destructive')}
      value={draft ?? value}
      onChange={(event) => setDraft(event.target.value)}
      onBlur={commit}
      onKeyDown={(event) => {
        if (composing(event)) return;
        // 입력 중에는 되돌리기가 맵이 아니라 글자에 적용되게 한다
        if (draft !== null && (event.metaKey || event.ctrlKey) && event.code === 'KeyZ') return event.stopPropagation();
        if (event.key === 'Enter') commit();
        if (event.key === 'Escape') {
          setDraft(null);
          setRejected(false);
        }
        props.onKeyDown?.(event);
      }}
    />
  );
}

export function Note({ tone = 'warning', children, action }: { tone?: 'warning' | 'error' | 'info'; children: React.ReactNode; action?: React.ReactNode }) {
  const color = { warning: 'border-warning/25 bg-warning/8 text-warning', error: 'border-destructive/25 bg-destructive/7 text-destructive', info: 'border-border bg-card text-muted-foreground' }[tone];
  const Icon = tone === 'info' ? InfoIcon : TriangleAlertIcon;
  return (
    <div className={cn('flex flex-wrap items-center gap-x-2.5 gap-y-2 rounded-xl border px-3.5 py-2.5 text-[13px] leading-5', color)}>
      <Icon className="size-3.5 shrink-0 self-start mt-[3px]" aria-hidden />
      <div className={cn('min-w-0 flex-1 text-start break-words', !!action && 'basis-40')}>{children}</div>
      {action}
    </div>
  );
}

/** 빈 화면에 두는 메모리 배치 모양의 표시 */
export function Mark() {
  return (
    <span className="mb-2 flex gap-[3px]" aria-hidden>
      {[14, 22, 14, 34, 14].map((width, index) => (
        <span key={index} className={cn('h-2.5 rounded-[2px]', index === 3 ? 'bg-primary' : index === 2 ? 'gap-cell' : 'bg-cell')} style={{ width }} />
      ))}
    </span>
  );
}

export function Empty({ title, children }: { title: string; children?: React.ReactNode }) {
  return (
    <div className="flex h-full flex-col items-center justify-center gap-3 p-8 text-center">
      {title && <Mark />}
      <p className="max-w-lg text-[17px] leading-snug font-semibold tracking-[-0.02em] text-balance">{title}</p>
      {children && <div className="flex max-w-md flex-col items-center gap-4 text-[13px] leading-[1.55] text-muted-foreground">{children}</div>}
    </div>
  );
}

/** 색을 구분하지 못해도 알 수 있게 아이콘과 문구를 함께 쓴다. */
/** 실행 중이면 초록, 멈췄으면 빨간 원. 색만으로 알리지 않게 옆에 글자를 둔다 */
export const StateDot = ({ on }: { on: boolean }) => <span className={cn('size-2 shrink-0 rounded-full', on ? 'bg-success' : 'bg-stopped')} aria-hidden />;

export function DeviceState({ device }: { device: Device }) {
  const { t } = usePreferences();
  const [Icon, text, color] = device.running
    ? device.fault
      ? ([TriangleAlertIcon, t('실행 중 · 장애 재현', 'Running · simulating a fault'), 'text-warning'] as const)
      : device.frozen
      ? ([PauseIcon, t('실행 중 · 값 멈춤', 'Running · values frozen'), 'text-warning'] as const)
      : ([null, t('실행 중', 'Running'), 'text-success'] as const)
    : device.note
      ? ([TriangleAlertIcon, t('시작 실패', 'Failed to start'), 'text-destructive'] as const)
      : ([null, t('정지', 'Stopped'), 'text-destructive'] as const);
  return (
    <span className={cn('inline-flex shrink-0 items-center gap-1 text-xs font-medium', color)}>
      {Icon ? <Icon className="size-3 fill-current/20" aria-hidden /> : <StateDot on={device.running} />}
      {text}
    </span>
  );
}

/** 이름을 왼쪽에, 입력과 설명을 오른쪽에 둔다. 긴 설명이 다른 칸을 밀지 않는다. */
export function FormRow({ as: Row = 'label', label, hint, error, children }: { /** 안에 버튼이 있으면 div. 이름을 눌러 첫 버튼이 눌리지 않게 한다 */ as?: 'label' | 'div'; label: string; hint?: string; error?: string | null; children: React.ReactNode }) {
  return (
    <Row className="grid grid-cols-[minmax(0,168px)_minmax(0,1.9fr)] gap-x-4 text-[13px]">
      <span className="pt-1.5 text-muted-foreground">{label}</span>
      <span className="flex min-w-0 flex-col gap-1">
        {children}
        {error ? <span className="text-xs leading-4 text-destructive">{error}</span> : hint && <span className="text-xs leading-4 text-muted-foreground">{hint}</span>}
      </span>
    </Row>
  );
}

/** 제목과 버튼은 고정하고 가운데만 스크롤되는 창 */
export function FormDialog({ title, description, footer, children, onClose, className }: { title: string; description?: string; footer: React.ReactNode; children: React.ReactNode; onClose: () => void; className?: string }) {
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className={cn('flex max-h-[92vh] flex-col gap-0 p-0 sm:max-w-2xl', className)}>
        <DialogHeader className="border-b px-5 pt-[18px] pb-4 pe-12">
          <DialogTitle>{title}</DialogTitle>
          {description && <DialogDescription>{description}</DialogDescription>}
        </DialogHeader>
        <div className="flex min-h-0 grow flex-col gap-3 overflow-y-auto px-5 py-4 has-[>[data-pages]]:overflow-hidden has-[>[data-pages]]:p-0">{children}</div>
        <div className="flex flex-wrap items-center justify-end gap-2 rounded-b-2xl border-t bg-card px-5 py-3">{footer}</div>
      </DialogContent>
    </Dialog>
  );
}

/** 창 안을 왼쪽 목록과 오른쪽 내용으로 나눈다. FormDialog 의 높이를 정해 두고 쓴다 */
export function Pages({ label, pages, chosen, onChoose, children }: { label: string; pages: readonly { id: string; name: string }[]; chosen: string; onChoose: (id: string) => void; children: React.ReactNode }) {
  return (
    <div data-pages className="grid min-h-0 flex-1 grid-cols-[176px_minmax(0,1fr)] grid-rows-[minmax(0,1fr)]">
      <div className="flex flex-col gap-px overflow-x-hidden overflow-y-auto border-e bg-card px-2 py-3" role="group" aria-label={label}>
        {pages.map(({ id, name }) => (
          <button key={id} aria-pressed={id === chosen} className={cn('min-h-8 rounded-md px-2.5 py-1 text-start text-[13px] outline-none focus-visible:ring-2 focus-visible:ring-ring', id === chosen ? 'bg-selection font-semibold text-primary' : 'font-medium hover:bg-foreground/6')} onClick={() => onChoose(id)}>
            {name}
          </button>
        ))}
      </div>
      <div key={chosen} className="flex min-w-0 flex-col gap-5 overflow-x-hidden overflow-y-auto px-5 py-4 text-[13px]">
        {children}
      </div>
    </div>
  );
}

export interface Question {
  title: string;
  body: string;
  action: string;
  run: () => void;
}

export function Confirm({ question, onClose }: { question: Question | null; onClose: () => void }) {
  const { t } = usePreferences();
  return (
    <AlertDialog open={question !== null} onOpenChange={(open) => !open && onClose()}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{question?.title}</AlertDialogTitle>
          <AlertDialogDescription>{question?.body}</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel>{t('취소', 'Cancel')}</AlertDialogCancel>
          <AlertDialogAction
            variant="destructive"
            onClick={() => {
              question?.run();
              onClose();
            }}
          >
            {question?.action}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

export function Snippet({ text }: { text: string }) {
  return (
    <div className="flex items-start gap-2 inset-box py-1.5 ps-3 pe-1.5">
      <pre className="min-w-0 flex-1 py-1 font-mono text-xs leading-5 break-words whitespace-pre-wrap select-text">{text}</pre>
      <CopyButton text={text} />
    </div>
  );
}

export function CopyButton({ text }: { text: string }) {
  const { t } = usePreferences();
  const [copied, setCopied] = useState(false);
  const copy = async () => {
    await navigator.clipboard.writeText(text);
    setCopied(true);
    setTimeout(() => setCopied(false), 1500);
  };
  return (
    <Button size="xs" variant="ghost" className="text-muted-foreground" onClick={() => void copy()}>
      {copied ? <CheckIcon /> : <CopyIcon />}
      {copied ? t('복사됨', 'Copied') : t('복사', 'Copy')}
    </Button>
  );
}
