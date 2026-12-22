<script setup lang="ts">
import { ChevronRight, FolderClosed } from '@lucide/vue'

import { TableCell, TableRow } from '@/components/ui/table'
import { isPlainClick } from './directory'
import FlowDragHandle from './FlowDragHandle.vue'

/** A folder that opens on its own page. Drop listeners pass through to the row. */
defineProps<{
  folder: { id: string; name: string; hasContents: boolean }
  href: string
  colspan: number
  dropActive: boolean
  draggable: boolean
  dragEnabled: boolean
}>()
const emit = defineEmits<{ follow: []; dragstart: [event: DragEvent]; dragend: [] }>()

function follow(event: MouseEvent) {
  if (!isPlainClick(event)) return
  event.preventDefault()
  emit('follow')
}
</script>

<template>
  <TableRow
    class="bg-muted/35 data-[drop-active=true]:bg-primary/15 data-[drop-active=true]:outline data-[drop-active=true]:-outline-offset-1 data-[drop-active=true]:outline-primary"
    :data-drop-active="dropActive"
  >
    <slot name="leading" />
    <TableCell :colspan="colspan">
      <div class="flex min-w-0 items-center gap-2">
        <FlowDragHandle
          v-if="draggable"
          :label="`Drag folder ${folder.name}`"
          :enabled="dragEnabled"
          @dragstart="emit('dragstart', $event)"
          @dragend="emit('dragend')"
        />
        <a
          :href="href"
          :data-folder-id="folder.id"
          :title="folder.name"
          class="inline-flex min-w-0 items-center gap-1.5 rounded-sm py-1 font-semibold hover:text-primary-text hover:underline focus-visible:ring-2 focus-visible:ring-ring"
          @click="follow"
        >
          <FolderClosed class="size-4 shrink-0 text-muted-foreground" />
          <span class="max-w-72 truncate 2xl:max-w-lg">{{ folder.name }}</span>
          <ChevronRight class="size-3.5 shrink-0 text-muted-foreground" />
        </a>
        <small
          v-if="!folder.hasContents"
          class="text-muted-foreground"
        >Empty folder</small>
      </div>
    </TableCell>
    <TableCell class="text-right">
      <slot name="actions" />
    </TableCell>
  </TableRow>
</template>
