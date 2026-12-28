import { type Draft, isDirty, startDraft } from './edit';

const key = (workspace: string) => `drafts:${workspace}`;

export function readDrafts(workspace: string): Record<string, Draft> {
  try {
    const stored = JSON.parse(localStorage.getItem(key(workspace)) ?? '{}') as Record<string, Pick<Draft, 'map' | 'rev' | 'saved'>>;
    return Object.fromEntries(Object.entries(stored).map(([id, { map, rev, saved }]) => [id, { ...startDraft(map, rev), saved }]));
  } catch {
    return {};
  }
}

/** 저장 공간이 모자라면 false. 편집은 화면에 그대로 남는다. */
export function writeDrafts(workspace: string, drafts: Record<string, Draft>): boolean {
  const dirty = Object.entries(drafts).filter(([, draft]) => isDirty(draft));
  try {
    if (!dirty.length) localStorage.removeItem(key(workspace));
    else localStorage.setItem(key(workspace), JSON.stringify(Object.fromEntries(dirty.map(([id, { map, rev, saved }]) => [id, { map, rev, saved }]))));
    return true;
  } catch {
    return false;
  }
}
