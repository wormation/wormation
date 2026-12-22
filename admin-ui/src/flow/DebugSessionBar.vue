<script setup lang="ts">
import { Bug } from '@lucide/vue'
import { computed } from 'vue'

import StatusBadge from '@/components/StatusBadge.vue'
import { Button } from '@/components/ui/button'
import { formatTime } from './runview'
import type { DebugSession } from './useRunSources'

const props = defineProps<{ session: DebugSession; changes: number; replays: boolean }>()
const emit = defineEmits<{ view: []; exit: [] }>()
const status = computed(() => props.session.record.state?.run)
const hint = computed(() => {
  if (props.replays) return 'Execute uses this execution’s event as $run.input.'
  return props.session.mode === 'pinned'
    ? 'The trigger’s pinned data changed. Execute takes $run.input from Run input.'
    : 'Execute takes its input from Run input.'
})
</script>

<template>
  <section
    aria-label="Debugging execution"
    class="flex flex-wrap items-center gap-x-3 gap-y-1 border-b bg-info/10 px-4 py-1.5 text-sm"
  >
    <Bug
      aria-hidden="true"
      class="size-4 shrink-0"
    />
    <strong>Debugging execution</strong>
    <span>{{ formatTime(status?.createdAt ?? '') }} · {{ session.trigger.name }}</span>
    <StatusBadge
      v-if="status"
      :status="status.status"
    />
    <span
      v-if="changes"
      class="text-muted-foreground"
    >{{ changes }} {{ changes === 1 ? 'node' : 'nodes' }} changed or removed since</span>
    <span class="min-w-0 flex-1 basis-60 text-xs text-muted-foreground">
      <template v-if="session.note">{{ session.note }} </template>{{ hint }}
    </span>
    <Button
      variant="link"
      size="sm"
      class="h-auto p-0"
      @click="emit('view')"
    >
      View source execution
    </Button>
    <Button
      variant="outline"
      size="sm"
      @click="emit('exit')"
    >
      Exit debugging
    </Button>
  </section>
</template>
