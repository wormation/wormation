<script setup lang="ts">
import { Pin, PinOff } from '@lucide/vue'
import { PopoverContent, PopoverPortal, PopoverRoot, PopoverTrigger } from 'reka-ui'
import { ref } from 'vue'

import { Button } from '@/components/ui/button'

const props = defineProps<{ nodes: { id: string; name: string }[] }>()
const emit = defineEmits<{ open: [id: string]; unpin: [ids: string[]] }>()
const open = ref(false)

function show(id: string) {
  open.value = false
  emit('open', id)
}
function unpinAll() {
  open.value = false
  emit('unpin', props.nodes.map(({ id }) => id))
}
</script>

<template>
  <PopoverRoot v-model:open="open">
    <PopoverTrigger as-child>
      <Button
        size="sm"
        variant="outline"
        :title="`Manual runs use pinned data on ${nodes.length} ${nodes.length === 1 ? 'node' : 'nodes'}`"
      >
        <Pin /> {{ nodes.length }} pinned
      </Button>
    </PopoverTrigger>
    <PopoverPortal>
      <PopoverContent
        align="end"
        :side-offset="4"
        :collision-padding="8"
        aria-label="Pinned nodes"
        class="z-50 flex max-h-(--reka-popover-content-available-height) w-72 flex-col gap-2 rounded-md border bg-popover p-3 text-sm text-popover-foreground shadow-md"
      >
        <p>Manual runs use pinned data on {{ nodes.length }} {{ nodes.length === 1 ? 'node' : 'nodes' }}.</p>
        <ul class="max-h-60 overflow-y-auto">
          <li
            v-for="node in nodes"
            :key="node.id"
            class="flex items-center gap-1"
          >
            <Button
              variant="ghost"
              size="sm"
              class="min-w-0 flex-1 justify-start"
              :title="node.name"
              @click="show(node.id)"
            >
              <span class="truncate">{{ node.name }}</span>
            </Button>
            <Button
              variant="ghost"
              size="icon-sm"
              :aria-label="`Unpin ${node.name}`"
              :title="`Unpin ${node.name}`"
              @click="emit('unpin', [node.id])"
            >
              <PinOff />
            </Button>
          </li>
        </ul>
        <Button
          variant="outline"
          size="sm"
          @click="unpinAll"
        >
          Unpin all
        </Button>
      </PopoverContent>
    </PopoverPortal>
  </PopoverRoot>
</template>
