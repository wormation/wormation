<script setup lang="ts">
import { ScrollText, X } from '@lucide/vue'

import { Button } from '@/components/ui/button'
import { Tabs, TabsContent, TabsList, TabsTrigger } from '@/components/ui/tabs'

import RunLogsPanel from './RunLogsPanel.vue'

defineProps<{
  id: string
  runId?: string
  revision: string
  discarded?: boolean
  inspectable: ReadonlySet<string>
  upgradeable: ReadonlySet<string>
  emptyMessage: string
}>()
const emit = defineEmits<{ inspect: [nodeId: string, itemIndex?: number]; upgrade: [nodeId: string]; close: [] }>()
const tab = defineModel<'logs' | 'trace'>('tab', { required: true })
</script>

<template>
  <Tabs
    :id="id"
    v-model="tab"
    :aria-labelledby="`${id}-title`"
    class="flex min-w-0 flex-col gap-0 border-t bg-card"
    :class="tab === 'trace' ? 'h-[min(24rem,50dvh)]' : 'h-[min(17rem,40dvh)]'"
    @keydown.esc.stop="emit('close')"
  >
    <header class="flex shrink-0 items-center gap-2 border-b px-3 py-1 md:px-5">
      <ScrollText
        class="size-4 text-muted-foreground"
        aria-hidden="true"
      />
      <h2
        :id="`${id}-title`"
        class="text-sm font-semibold"
      >
        Debug
      </h2>
      <TabsList>
        <TabsTrigger value="logs">
          Logs
        </TabsTrigger>
        <TabsTrigger value="trace">
          Trace
        </TabsTrigger>
      </TabsList>
      <Button
        class="ml-auto"
        variant="ghost"
        size="icon-sm"
        aria-label="Close Debug"
        title="Close Debug"
        @click="emit('close')"
      >
        <X />
      </Button>
    </header>
    <TabsContent
      class="min-h-0 overflow-auto"
      value="logs"
    >
      <RunLogsPanel
        v-if="tab === 'logs'"
        :key="runId"
        :run-id="runId"
        :revision="revision"
        :discarded="discarded"
        :inspectable="inspectable"
        :upgradeable="upgradeable"
        :empty-message="emptyMessage"
        @inspect="(id, index) => emit('inspect', id, index)"
        @upgrade="emit('upgrade', $event)"
      />
    </TabsContent>
    <TabsContent
      v-if="tab === 'trace'"
      class="min-h-0 overflow-auto"
      value="trace"
    >
      <slot name="trace" />
    </TabsContent>
  </Tabs>
</template>
