<script setup lang="ts">
import { ref, watch } from 'vue'
import { kvClient, errorMessage } from '@/api/client'
import { Input } from '@/components/ui/input'
import { useAuthStore } from '@/stores/auth'

defineEmits<{ pick: [key: string] }>()
const auth = useAuthStore()
const prefix = ref('')
const live = ref(false)
const active = ref(false)
const keys = ref<string[]>([])
const problem = ref('')
function toggle(event: Event) {
  active.value = event.target instanceof HTMLDetailsElement && event.target.open
}
watch([active, prefix, live, () => auth.user?.tenantId], ([show, search, mode, tenant], _, cleanup) => {
  keys.value = []
  problem.value = ''
  if (!show || !tenant) return
  const request = new AbortController()
  const { signal } = request
  cleanup(() => request.abort())
  kvClient.listKeys({ prefix: search, live: mode, limit: 12 }, { signal }).then(page => {
    if (!signal.aborted) keys.value = page.entries.map(row => row.key)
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
    <p class="text-xs text-muted-foreground">
      Manual runs use Test keys. Triggers use Live keys. Picking a key only inserts its name.
    </p>
    <label><input
      v-model="live"
      type="checkbox"
    > Browse Live keys</label>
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
      v-for="name in keys"
      :key="name"
      type="button"
      class="block w-full truncate rounded p-1 text-left font-mono hover:bg-muted"
      @click="$emit('pick', name)"
    >
      {{ name }}
    </button>
  </details>
</template>
