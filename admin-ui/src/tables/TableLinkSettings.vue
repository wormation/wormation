<script setup lang="ts">
import { onBeforeUnmount, ref, watch } from 'vue'

import { errorMessage, tableClient } from '@/api/client'
import SimpleSelect, { type Option } from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { isText } from '@/tables/values'
import { useAuthStore } from '@/stores/auth'
import TablePicker from './TablePicker.vue'
import { tableChoices, type TableChoice } from './tableChoices'

const props = defineProps<{ tableId: string; disabled?: boolean }>()
const target = defineModel<string>('target', { required: true })
const label = defineModel<string>('label', { required: true })
const rowId: Option = { value: 'none', label: 'Use row ID' }
const auth = useAuthStore()
const targets = ref<TableChoice[]>([])
const labels = ref<Option[]>([rowId])
const state = ref<'loading' | 'ready' | 'error'>('loading')
const error = ref('')
let request: AbortController | undefined

async function load(work: (signal: AbortSignal) => Promise<void>) {
  request?.abort()
  const controller = new AbortController()
  request = controller
  state.value = 'loading'
  try {
    await work(controller.signal)
    if (!controller.signal.aborted) state.value = 'ready'
  } catch (failure) {
    if (controller.signal.aborted) return
    error.value = errorMessage(failure)
    state.value = 'error'
  }
}

async function loadLabels(signal: AbortSignal) {
  if (!target.value) return
  const { schema } = await tableClient.getTable({ tableId: target.value }, { signal })
  if (signal.aborted) return
  labels.value = [rowId, ...(schema?.columns ?? []).flatMap(({ id, spec }) =>
    spec && isText(spec.kind) ? [{ value: id, label: spec.name }] : [])]
}

function loadAll() {
  return load(async (signal) => {
    const response = await tableClient.listTables({ includeFolders: true }, { signal })
    if (signal.aborted) return
    targets.value = tableChoices(response, props.tableId)
    await loadLabels(signal)
  })
}

watch([() => auth.user?.tenantId, () => props.tableId], () => {
  targets.value = []
  labels.value = [rowId]
  void loadAll()
}, { immediate: true })
watch(target, () => {
  label.value = 'none'
  labels.value = [rowId]
  void load(loadLabels)
})
onBeforeUnmount(() => request?.abort())
</script>

<template>
  <fieldset
    :disabled="disabled"
    class="space-y-2"
  >
    <legend class="sr-only">
      Link settings
    </legend>
    <div
      v-if="targets.length"
      class="grid gap-3 sm:grid-cols-2"
    >
      <div class="space-y-1 text-sm">
        <p class="font-medium">
          Target table
        </p>
        <TablePicker
          v-model="target"
          :options="targets"
          :disabled="disabled"
          label="Target table"
          placeholder="Select target table"
        />
      </div>
      <div
        v-if="target"
        class="space-y-1 text-sm"
      >
        <p class="font-medium">
          Row label
        </p>
        <SimpleSelect
          v-model="label"
          :options="labels"
          size="default"
          :disabled="disabled || state === 'loading'"
          aria-label="Row label"
        />
      </div>
    </div>
    <div
      v-if="state === 'error'"
      class="flex flex-wrap items-center gap-2 text-sm"
    >
      <p
        role="alert"
        class="text-destructive"
      >
        Could not load {{ targets.length ? 'row labels' : 'tables' }}: {{ error }}
      </p>
      <Button
        type="button"
        size="sm"
        variant="outline"
        @click="loadAll"
      >
        Retry
      </Button>
    </div>
    <p
      v-else-if="!targets.length"
      role="status"
      class="text-sm text-muted-foreground"
    >
      {{ state === 'loading' ? 'Loading tables…' : 'There is no other table to link to. Create one first or change the type.' }}
    </p>
  </fieldset>
</template>
