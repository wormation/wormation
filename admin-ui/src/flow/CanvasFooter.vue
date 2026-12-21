<script setup lang="ts">
import { ArrowDown, ArrowRight, Bug, ChevronDown, Network, ScrollText } from '@lucide/vue'
import { DropdownMenuContent, DropdownMenuItem, DropdownMenuPortal, DropdownMenuRoot, DropdownMenuTrigger } from 'reka-ui'
import { Button } from '@/components/ui/button'
import { layouts, type LayoutAxis } from './editorCommands'

defineProps<{
  editable: boolean
  canAlign: boolean
  debugAvailable: boolean
  debugPanelId: string
  historyTrace: boolean
  debugTab?: 'trace' | 'logs'
}>()
const showDebug = defineModel<boolean>('showDebug', { required: true })
defineEmits<{ align: [axis: LayoutAxis]; logs: []; trace: [] }>()
</script>

<template>
  <div
    v-if="debugAvailable || editable"
    class="col-span-full min-w-0"
  >
    <div class="flex items-center border-t px-3 py-1 md:px-5">
      <Button
        v-if="debugAvailable"
        :id="`${debugPanelId}-toggle`"
        variant="ghost"
        size="xs"
        :aria-expanded="showDebug && (!historyTrace || debugTab === 'trace')"
        :aria-controls="showDebug ? debugPanelId : undefined"
        @click="historyTrace ? $emit('trace') : showDebug = !showDebug"
      >
        <Bug /> {{ historyTrace ? 'Trace' : 'Debug' }}
      </Button>
      <Button
        v-if="debugAvailable && historyTrace"
        :id="`${debugPanelId}-logs`"
        variant="ghost"
        size="xs"
        :aria-expanded="showDebug && debugTab === 'logs'"
        :aria-controls="showDebug ? debugPanelId : undefined"
        @click="$emit('logs')"
      >
        <ScrollText /> Logs
      </Button>
      <DropdownMenuRoot v-if="editable">
        <DropdownMenuTrigger as-child>
          <Button
            variant="ghost"
            size="xs"
            :disabled="!canAlign"
          >
            <Network /> Align nodes <ChevronDown />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuPortal>
          <DropdownMenuContent
            side="top"
            align="start"
            aria-label="Align nodes"
            class="z-50 min-w-40 rounded-md border bg-popover p-1 text-sm text-popover-foreground shadow-md"
            @keydown.backspace.prevent
          >
            <DropdownMenuItem
              v-for="layout in layouts"
              :key="layout.axis"
              class="flex cursor-default items-center gap-2 rounded-sm px-2 py-1.5 outline-none data-highlighted:bg-accent [&_svg]:size-4"
              @select="$emit('align', layout.axis)"
            >
              <component :is="layout.axis === 'x' ? ArrowRight : ArrowDown" /> {{ layout.label }}
            </DropdownMenuItem>
          </DropdownMenuContent>
        </DropdownMenuPortal>
      </DropdownMenuRoot>
    </div>
    <slot v-if="debugAvailable && showDebug" />
  </div>
</template>
