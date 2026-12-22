<script setup lang="ts">
import { ChevronRight, Ellipsis } from '@lucide/vue'
import { useMediaQuery } from '@vueuse/core'
import { DropdownMenuContent, DropdownMenuItem, DropdownMenuPortal, DropdownMenuRoot, DropdownMenuTrigger } from 'reka-ui'
import { computed } from 'vue'

import { Button } from '@/components/ui/button'
import { isPlainClick } from './directory'

/** Path above a one-level folder listing. The root has an empty ID. Ancestors accept drops. */
const props = defineProps<{
  label: string
  ancestors: { id: string; name: string }[]
  current: string
  href: (id: string) => string
  hovered?: string
}>()
const emit = defineEmits<{
  follow: [id: string]
  hover: [event: DragEvent, id: string]
  leave: [event: DragEvent, id: string]
  drop: [event: DragEvent, id: string]
}>()
const wide = useMediaQuery('(min-width: 48rem)')
const overflow = computed(() => props.ancestors.length > (wide.value ? 4 : 1) ? props.ancestors.slice(0, -1) : [])
const visible = computed(() => props.ancestors.slice(overflow.value.length))

function follow(event: MouseEvent, id: string) {
  if (!isPlainClick(event)) return
  event.preventDefault()
  emit('follow', id)
}
</script>

<template>
  <nav
    :aria-label="label"
    class="flex min-w-0 max-w-full items-center gap-1"
  >
    <DropdownMenuRoot
      v-if="overflow.length"
      :modal="false"
    >
      <DropdownMenuTrigger as-child>
        <Button
          size="icon-sm"
          variant="ghost"
          aria-label="Show parent folders"
        >
          <Ellipsis />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuPortal>
        <DropdownMenuContent
          align="start"
          :side-offset="4"
          class="z-50 max-h-(--reka-dropdown-menu-content-available-height) min-w-40 max-w-72 overflow-y-auto rounded-md border bg-popover p-1 text-sm text-popover-foreground shadow-md"
        >
          <DropdownMenuItem
            v-for="parent in overflow"
            :key="parent.id"
            as-child
          >
            <a
              :href="href(parent.id)"
              class="block rounded-sm px-2 py-1.5 wrap-anywhere outline-none data-highlighted:bg-accent"
              @click="follow($event, parent.id)"
            >{{ parent.name }}</a>
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenuPortal>
    </DropdownMenuRoot>
    <ChevronRight
      v-if="overflow.length"
      class="size-4 shrink-0 text-muted-foreground"
    />
    <template
      v-for="parent in visible"
      :key="parent.id"
    >
      <a
        :href="href(parent.id)"
        :title="parent.name"
        :data-drop-active="hovered === parent.id"
        class="truncate rounded-sm px-1.5 py-1 font-medium text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring data-[drop-active=true]:bg-primary/15 data-[drop-active=true]:ring-2 data-[drop-active=true]:ring-primary"
        @click="follow($event, parent.id)"
        @dragover="emit('hover', $event, parent.id)"
        @dragleave="emit('leave', $event, parent.id)"
        @drop="emit('drop', $event, parent.id)"
      >{{ parent.name }}</a>
      <ChevronRight class="size-4 shrink-0 text-muted-foreground" />
    </template>
    <span
      aria-current="page"
      :title="current"
      class="truncate px-1 font-semibold"
    >{{ current }}</span>
    <slot />
  </nav>
</template>
