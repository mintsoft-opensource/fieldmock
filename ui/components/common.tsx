'use client';

import { cn } from 'cn';
import { PauseIcon, PlayIcon, SquareIcon, TriangleAlertIcon } from 'lucide-react';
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
import { usePreferences } from '@/lib/preferences';
import type { Device } from '@/lib/types';

export function Field({ label, hint, children, className }: { label: string; hint?: string; children: React.ReactNode; className?: string }) {
  return (
    <label className={cn('flex min-w-0 flex-col gap-1 text-xs text-muted-foreground', className)}>
      <span>{label}</span>
      <span className="text-foreground">{children}</span>
      {hint && <span>{hint}</span>}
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
        if (event.nativeEvent.isComposing) return;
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
  const color = { warning: 'border-warning/40 text-warning', error: 'border-destructive/40 text-destructive', info: 'text-muted-foreground' }[tone];
  return (
    <div className={cn('flex flex-wrap items-center gap-2 border px-3 py-1.5 text-[13px]', color)}>
      <div className="min-w-0 flex-1 break-words">{children}</div>
      {action}
    </div>
  );
}

export function Empty({ title, children }: { title: string; children?: React.ReactNode }) {
  return (
    <div className="flex h-full flex-col items-center justify-center gap-3 p-8 text-center">
      <p className="text-sm font-semibold">{title}</p>
      {children && <div className="flex max-w-md flex-col items-center gap-3 text-sm text-muted-foreground">{children}</div>}
    </div>
  );
}

/** 색을 구분하지 못해도 알 수 있게 아이콘과 문구를 함께 쓴다. */
export function DeviceState({ device }: { device: Device }) {
  const { t } = usePreferences();
  const [Icon, text, color] = device.running
    ? device.frozen
      ? ([PauseIcon, t('실행 중 · 값 멈춤', 'Running · values frozen'), 'text-warning'] as const)
      : ([PlayIcon, t('실행 중', 'Running'), 'text-success'] as const)
    : device.note
      ? ([TriangleAlertIcon, t('시작 실패', 'Failed to start'), 'text-destructive'] as const)
      : ([SquareIcon, t('정지', 'Stopped'), 'text-muted-foreground'] as const);
  return (
    <span className={cn('inline-flex shrink-0 items-center gap-1 text-xs', color)}>
      <Icon className="size-3" aria-hidden />
      {text}
    </span>
  );
}

/** 이름을 왼쪽에, 입력과 설명을 오른쪽에 둔다. 긴 설명이 다른 칸을 밀지 않는다. */
export function FormRow({ label, hint, error, children }: { label: string; hint?: string; error?: string | null; children: React.ReactNode }) {
  return (
    <label className="grid grid-cols-[168px_minmax(0,1fr)] gap-x-4 text-[13px]">
      <span className="pt-1.5">{label}</span>
      <span className="flex min-w-0 flex-col gap-1">
        {children}
        {error ? <span className="text-xs text-destructive">{error}</span> : hint && <span className="text-xs text-muted-foreground">{hint}</span>}
      </span>
    </label>
  );
}

/** 제목과 버튼은 고정하고 가운데만 스크롤되는 창 */
export function FormDialog({ title, description, footer, children, onClose, className }: { title: string; description?: string; footer: React.ReactNode; children: React.ReactNode; onClose: () => void; className?: string }) {
  return (
    <Dialog open onOpenChange={(open) => !open && onClose()}>
      <DialogContent className={cn('flex max-h-[92vh] flex-col gap-0 p-0 sm:max-w-2xl', className)}>
        <DialogHeader className="border-b px-4 py-3">
          <DialogTitle>{title}</DialogTitle>
          {description && <DialogDescription>{description}</DialogDescription>}
        </DialogHeader>
        <div className="flex min-h-0 flex-col gap-3 overflow-y-auto p-4">{children}</div>
        <div className="flex flex-wrap items-center justify-end gap-2 border-t px-4 py-3">{footer}</div>
      </DialogContent>
    </Dialog>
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

export function CopyButton({ text }: { text: string }) {
  const { t } = usePreferences();
  const [copied, setCopied] = useState(false);
  const copy = async () => {
    await navigator.clipboard.writeText(text);
    setCopied(true);
    setTimeout(() => setCopied(false), 1500);
  };
  return (
    <Button size="sm" variant="outline" onClick={() => void copy()}>
      {copied ? t('복사됨', 'Copied') : t('복사', 'Copy')}
    </Button>
  );
}
