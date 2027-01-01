"use client"

import * as React from "react"
import { ContextMenu as ContextMenuPrimitive } from "@base-ui/react/context-menu"
import { cn } from "cn"

export interface MenuEntry {
  label: string
  icon?: React.ReactNode
  /** 같은 일을 하는 단축키 */
  keys?: string
  disabled?: boolean
  danger?: boolean
  run: () => void
}

/** 감싼 자리를 오른쪽 클릭하면 메뉴를 연다. null 은 구분선이다. */
export function RightClick({
  entries,
  finalFocus,
  ...trigger
}: ContextMenuPrimitive.Trigger.Props & {
  entries: (MenuEntry | null)[]
  finalFocus?: ContextMenuPrimitive.Popup.Props["finalFocus"]
}) {
  return (
    <ContextMenuPrimitive.Root>
      <ContextMenuPrimitive.Trigger {...trigger} />
      <ContextMenuPrimitive.Portal>
        <ContextMenuPrimitive.Positioner className="z-50 outline-none">
          <ContextMenuPrimitive.Popup
            finalFocus={finalFocus}
            className="min-w-48 rounded-xl border bg-popover p-1 text-popover-foreground shadow-float outline-none"
          >
            {entries.map((entry, index) =>
              entry ? (
                <ContextMenuPrimitive.Item
                  key={index}
                  disabled={entry.disabled}
                  onClick={entry.run}
                  className={cn(
                    "flex h-8 cursor-default items-center gap-2.5 rounded-lg px-2.5 text-[13px] outline-none select-none data-disabled:opacity-40 data-highlighted:bg-foreground/8 [&_svg]:size-3.5 [&_svg]:shrink-0",
                    entry.danger ? "text-destructive" : "[&_svg]:text-muted-foreground"
                  )}
                >
                  {entry.icon}
                  <span className="flex-1">{entry.label}</span>
                  {entry.keys && <span className="ps-4 text-xs text-muted-foreground">{entry.keys}</span>}
                </ContextMenuPrimitive.Item>
              ) : (
                <ContextMenuPrimitive.Separator key={index} className="mx-2 my-1 h-px bg-border" />
              )
            )}
          </ContextMenuPrimitive.Popup>
        </ContextMenuPrimitive.Positioner>
      </ContextMenuPrimitive.Portal>
    </ContextMenuPrimitive.Root>
  )
}
