<script setup lang="ts">
import { ref, watch } from 'vue'
import { kvClient, errorMessage } from '@/api/client'
import { Input } from '@/components/ui/input'
import { useAuthStore } from '@/stores/auth'
import { kvType, kvTypes } from '@/lib/kvValue'
import type { KvMetadata } from '@/gen/wormation/v1/kv_pb'

defineEmits<{ pick: [key: string, type: string] }>()
const auth = useAuthStore()
const prefix = ref('')
const active = ref(false)
const keys = ref<KvMetadata[]>([])
const problem = ref('')
function toggle(event: Event) {
  active.value = event.target instanceof HTMLDetailsElement && event.target.open
}
watch([active, prefix, () => auth.user?.tenantId], ([show, search, tenant], _, cleanup) => {
  keys.value = []
  problem.value = ''
  if (!show || !tenant) return
  const request = new AbortController()
  const { signal } = request
  cleanup(() => request.abort())
  kvClient.listKeys({ prefix: search, limit: 12 }, { signal }).then(page => {
    if (!signal.aborted) keys.value = page.entries
  }).catch((e: unknown) => { if (!signal.aborted) problem.value = errorMessage(e) })
})
</script>

<template>
  <details
    class="space-y-2 text-sm"
    @toggle="toggle"
  >
    <summary class="cursor-pointer">
      Choose an existing key
    </summary>
    <Input
      v-model="prefix"
      placeholder="Search by prefix"
      aria-label="Search keys"
    />
    <p
      v-if="problem"
      role="alert"
    >
      {{ problem }}
    </p>
    <button
      v-for="row in keys"
      :key="row.key"
      type="button"
      class="flex w-full justify-between gap-2 rounded p-1 text-left hover:bg-muted"
      @click="$emit('pick', row.key, kvType(row.kind))"
    >
      <span class="truncate font-mono">{{ row.key }}</span>
      <span class="shrink-0 text-muted-foreground">{{ kvTypes.get(kvType(row.kind)) }}</span>
    </button>
  </details>
</template>
