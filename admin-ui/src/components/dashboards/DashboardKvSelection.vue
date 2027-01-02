<script setup lang="ts">
import { computed, ref, useId, watch } from 'vue'
import { kvClient } from '@/api/client'
import KvKeyPicker from '@/flow/fields/KvKeyPicker.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { discoverJsonPaths, type KvReading, type KvSelection } from '@/lib/dashboards'
import { kvType, kvTypes } from '@/lib/kvValue'

const props = defineProps<{ reading?: KvReading }>()
const selection = defineModel<KvSelection>({ required: true })
const list = useId()
const paths = ref<string[]>([])
const known = ref<{ key: string; kind: string }>()
const kind = computed(() => known.value?.key === selection.value.key ? known.value.kind : '')
const type = computed(() => kvTypes.get(kind.value))
const scalar = computed(() => !!type.value && kind.value !== 'object' && kind.value !== 'array')
const suggest = ref(false)
watch(() => selection.value.key, key => {
  if (known.value?.key !== key) known.value = undefined
  suggest.value = false
})
// Use the batched preview's root type even when the selected property failed.
watch(() => props.reading, reading => {
  if (reading) known.value = { key: selection.value.key, kind: kvType(reading.source_kind ?? '') }
}, { immediate: true })

function pick(key: string, valueType: string) {
  selection.value = key !== selection.value.key && valueType !== 'object' && valueType !== 'array'
    ? { key }
    : { ...selection.value, key }
  known.value = { key, kind: valueType }
}

watch([() => selection.value.key, suggest], ([key, enabled], _, cleanup) => {
  paths.value = []
  if (!key || !enabled) return
  const controller = new AbortController()
  const { signal } = controller
  const timer = setTimeout(async () => {
    try {
      const sample = await kvClient.getKey({ key }, { signal })
      if (signal.aborted || !sample.metadata) return
      known.value = { key, kind: kvType(sample.metadata.kind) }
      if (scalar.value) return
      const value: unknown = JSON.parse(sample.valueJson)
      paths.value = discoverJsonPaths([value]).map(item => item.path)
    } catch {
      // Suggestions are optional. The authorized preview reports read errors.
    }
  }, 300)
  cleanup(() => {
    clearTimeout(timer)
    controller.abort()
  })
}, { immediate: true })
</script>

<template>
  <div class="space-y-2 text-sm">
    <label class="block">Key <span class="text-muted-foreground">{{ type }}</span>
      <Input
        :model-value="selection.key"
        placeholder="erp.sync"
        @update:model-value="selection = { ...selection, key: String($event) }"
      />
    </label>
    <KvKeyPicker @pick="pick" />
    <div
      v-if="scalar && (selection.path || selection.length)"
      class="space-y-2"
    >
      <p
        class="text-sm break-all"
        role="status"
      >
        {{ type }} has no properties. Remove {{ selection.path || 'Array length' }} to read this key directly.
      </p>
      <Button
        type="button"
        size="sm"
        variant="outline"
        @click="selection = { key: selection.key }"
      >
        Use whole value
      </Button>
    </div>
    <template v-else-if="!scalar">
      <label class="block">Property (optional)
        <Input
          :list="list"
          :model-value="selection.path ?? ''"
          placeholder="processed or items[0].price"
          @focus="suggest = true"
          @update:model-value="selection = { ...selection, path: String($event) || undefined }"
        />
      </label>
      <datalist :id="list">
        <option
          v-for="path in paths"
          :key="path"
          :value="path"
        />
      </datalist>
      <label class="flex items-center gap-2">
        <input
          type="checkbox"
          :checked="selection.length"
          @change="selection = { ...selection, length: !selection.length }"
        >
        Array length
      </label>
    </template>
  </div>
</template>
