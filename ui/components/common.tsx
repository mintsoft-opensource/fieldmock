'use client';

import { cn } from 'cn';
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
import { NativeSelect, NativeSelectOption } from '@/components/ui/native-select';
import { usePreferences } from '@/lib/preferences';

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

/** 입력하는 동안은 화면에만 두고, 벗어나거나 Enter 를 누르면 넘긴다. onCommit 이 false 를 돌려주면 원래 값으로 되돌린다. */
export function CommitInput({
  value,
  onCommit,
  className,
  ...props
}: Omit<React.ComponentProps<'input'>, 'value' | 'onChange'> & { value: string; onCommit: (value: string) => boolean | void }) {
  const [draft, setDraft] = useState<string | null>(null);
  const commit = () => {
    if (draft !== null && draft !== value) onCommit(draft);
    setDraft(null);
  };
  return (
    <input
      autoComplete="off"
      spellCheck={false}
      {...props}
      className={cn('cell', className)}
      value={draft ?? value}
      onChange={(event) => setDraft(event.target.value)}
      onBlur={commit}
      onKeyDown={(event) => {
        if (event.nativeEvent.isComposing) return;
        // 입력 중에는 되돌리기가 맵이 아니라 글자에 적용되게 한다
        if (draft !== null && (event.metaKey || event.ctrlKey) && event.code === 'KeyZ') return event.stopPropagation();
        if (event.key === 'Enter') commit();
        if (event.key === 'Escape') setDraft(null);
        props.onKeyDown?.(event);
      }}
    />
  );
}

export function Note({ tone = 'warning', children, action }: { tone?: 'warning' | 'error' | 'info'; children: React.ReactNode; action?: React.ReactNode }) {
  const color = { warning: 'border-warning/40 text-warning', error: 'border-destructive/40 text-destructive', info: 'text-muted-foreground' }[tone];
  return (
    <div className={cn('flex flex-wrap items-center gap-2 rounded-lg border px-3 py-2 text-[13px]', color)}>
      <div className="min-w-0 flex-1 break-words">{children}</div>
      {action}
    </div>
  );
}

export function Empty({ title, children }: { title: string; children?: React.ReactNode }) {
  return (
    <div className="flex h-full flex-col items-center justify-center gap-3 p-8 text-center">
      <p className="font-medium">{title}</p>
      {children && <div className="flex max-w-md flex-col items-center gap-3 text-sm text-muted-foreground">{children}</div>}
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
