<script lang="ts">
import type { Component } from 'vue'

export interface RowAction {
  label: string
  icon: Component
  run: () => void | Promise<void>
  disabled?: boolean
  destructive?: boolean
  /** A line separates neighboring actions of different groups. */
  group?: string
  shortcut?: { label: string; keys: string }
  description?: string
  /** Makes this a checkbox item. Toggling it keeps the menu open. */
  checked?: boolean
}
</script>

<script setup lang="ts">
import { Check, Ellipsis } from '@lucide/vue'
import { DropdownMenuCheckboxItem, DropdownMenuContent, DropdownMenuItem, DropdownMenuPortal, DropdownMenuRoot, DropdownMenuSeparator, DropdownMenuTrigger } from 'reka-ui'
import { type ComponentPublicInstance, useId, useTemplateRef } from 'vue'

import { Button } from '@/components/ui/button'

/**
 * `toolbar` runs an action after the menu has closed, so a dialog returns focus to the
 * menu button, and keeps page shortcuts from reaching the menu.
 */
const props = defineProps<{ label: string; actions: RowAction[]; toolbar?: boolean }>()
const open = defineModel<boolean>('open', { default: false })
const id = useId()
const trigger = useTemplateRef<ComponentPublicInstance<object, { $el: HTMLElement }>>('trigger')
let chosen: RowAction | undefined

function select(action: RowAction, event: Event) {
  if (action.checked !== undefined) {
    event.preventDefault()
    void action.run()
  } else if (props.toolbar) chosen = action
  else void action.run()
}

function closed(event: Event) {
  const action = chosen
  chosen = undefined
  if (!action) return
  // The dialog must see the button focused when it opens, so do not wait for Reka's timer.
  event.preventDefault()
  setTimeout(() => {
    trigger.value?.$el.focus()
    void action.run()
  })
}

function swallowShortcut(event: KeyboardEvent) {
  if (!props.toolbar || !(event.metaKey || event.ctrlKey)) return
  event.preventDefault()
  event.stopPropagation()
}
</script>

<template>
  <DropdownMenuRoot
    v-model:open="open"
    :modal="false"
  >
    <DropdownMenuTrigger as-child>
      <Button
        ref="trigger"
        type="button"
        size="icon-sm"
        variant="ghost"
        :aria-label="label"
        :title="label"
        class="text-muted-foreground"
      >
        <Ellipsis />
      </Button>
    </DropdownMenuTrigger>
    <DropdownMenuPortal>
      <DropdownMenuContent
        align="end"
        :side-offset="4"
        :collision-padding="8"
        class="z-50 max-h-(--reka-dropdown-menu-content-available-height) min-w-40 overflow-y-auto rounded-md border bg-popover p-1 text-sm text-popover-foreground shadow-md"
        @close-auto-focus="closed"
        @keydown.capture="swallowShortcut"
      >
        <template
          v-for="(action, index) in actions"
          :key="action.label"
        >
          <DropdownMenuSeparator
            v-if="action.destructive || (index > 0 && action.group !== actions[index - 1]?.group)"
            class="my-1 h-px bg-border"
          />
          <component
            :is="action.checked === undefined ? DropdownMenuItem : DropdownMenuCheckboxItem"
            v-bind="action.checked === undefined ? {} : { modelValue: action.checked }"
            :class="{ 'text-destructive': action.destructive }"
            :disabled="action.disabled"
            :aria-labelledby="action.shortcut || action.description ? `${id}-${index}` : undefined"
            :aria-describedby="action.description ? `${id}-${index}-help` : undefined"
            :aria-keyshortcuts="action.shortcut?.keys"
            class="flex cursor-default items-center gap-2 rounded-sm px-2 py-1.5 outline-none data-highlighted:bg-accent data-disabled:opacity-50 [&>svg]:size-4"
            @select="select(action, $event)"
          >
            <component :is="action.icon" />
            <template v-if="!action.shortcut && !action.description && action.checked === undefined">
              {{ action.label }}
            </template>
            <template v-else>
              <span class="min-w-0 flex-1">
                <span :id="`${id}-${index}`">{{ action.label }}</span>
                <span
                  v-if="action.description"
                  :id="`${id}-${index}-help`"
                  class="block max-w-64 text-xs text-muted-foreground"
                >{{ action.description }}</span>
              </span>
              <span
                v-if="action.shortcut"
                class="ps-4 text-xs text-muted-foreground"
              >{{ action.shortcut.label }}</span>
              <Check
                v-if="action.checked !== undefined"
                :class="{ invisible: !action.checked }"
                aria-hidden="true"
              />
            </template>
          </component>
        </template>
      </DropdownMenuContent>
    </DropdownMenuPortal>
  </DropdownMenuRoot>
</template>
