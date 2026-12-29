<script setup lang="ts">
import { Plus, X } from '@lucide/vue'
import { computed, inject, provide, ref, watch, type AriaAttributes } from 'vue'
import { Button } from '@/components/ui/button'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { expressionInputPage } from '../dataMapping'
import ExpressionModeField from './ExpressionModeField.vue'

type Pair = { name: string; value: string }
const props = defineProps<{ inputId: string; nodeId: string; runId?: string; label: string; readonly?: boolean; control?: AriaAttributes; columnFilters?: boolean; arrayBinding?: boolean }>()
const model = defineModel<Pair[]>()
const rows = computed(() => model.value ?? [])
const columns = computed(() => [{ key: 'name', label: props.columnFilters ? 'Column' : 'Name' }, { key: 'value', label: 'Value' }] as const)
const input = inject(expressionInputPage)
const page = computed(() => {
  const sample = input?.value
  return sample?.nodeId === props.nodeId && sample.runId === props.runId ? sample : undefined
})
const selected = ref('0')
watch(page, () => { selected.value = '0' })
const samples = computed(() => {
  const sample = page.value
  return sample?.items.map((_, i) => ({ value: String(i), label: `Item ${sample.offset + i + 1}` })) ?? []
})
provide(expressionInputPage, computed(() => {
  const sample = page.value
  const index = Number(selected.value)
  if (!sample || !index) return sample
  return { ...sample, offset: sample.offset + index, items: sample.items.slice(index) }
}))

// Keep editor state with a row even when identical pairs precede it.
let nextId = 0
const ids = ref<number[]>([])
watch(() => rows.value.length, length => {
  ids.value.splice(length)
  while (ids.value.length < length) ids.value.push(nextId++)
}, { immediate: true })

function update(index: number, key: keyof Pair, value: unknown) {
  if (typeof value !== 'string') return
  model.value = rows.value.map((row, i) => i === index ? { ...row, [key]: value } : row)
}

function remove(index: number) {
  ids.value.splice(index, 1)
  model.value = rows.value.filter((_, i) => i !== index)
}
</script>

<template>
  <div
    role="group"
    :aria-label="label"
    class="@container grid min-w-0 gap-2"
    @focusin.stop
    @dragover.stop
    @drop.stop
  >
    <p
      v-if="arrayBinding"
      class="text-xs text-muted-foreground"
    >
      Each name and value is evaluated per item. Expression above the list uses the first item for the entire array.
    </p>
    <div
      v-if="!readonly && samples.length > 1 && rows.length"
      class="flex items-center gap-2 text-xs"
    >
      <label :for="`${inputId}-sample`">Preview with</label>
      <SimpleSelect
        :id="`${inputId}-sample`"
        v-model="selected"
        :options="samples"
        size="sm"
      />
    </div>
    <div
      v-for="(row, i) in rows"
      :key="ids[i]"
      class="grid min-w-0 grid-cols-[minmax(0,1fr)_auto] items-start gap-2 border-t pt-2 @min-[32rem]:grid-cols-[1fr_1fr_auto]"
    >
      <div
        v-for="column in columns"
        :key="column.key"
        role="group"
        :aria-label="`${label} ${i + 1} ${column.label}`"
        class="col-start-1 grid min-w-0 gap-1 @min-[32rem]:col-auto"
      >
        <span class="text-xs font-medium">{{ column.label }}</span>
        <ExpressionModeField
          :input-id="`${inputId}-${ids[i]}-${column.key}`"
          :label="`${label} ${i + 1} ${column.label}`"
          :node-id="nodeId"
          :run-id="runId"
          :readonly="readonly"
          :control="control"
          :model-value="row[column.key]"
          @update:model-value="update(i, column.key, $event)"
        />
      </div>
      <Button
        v-if="!readonly"
        type="button"
        variant="ghost"
        size="icon-sm"
        class="col-start-2 row-start-1 @min-[32rem]:col-start-3"
        :aria-label="`Remove ${label} ${i + 1}`"
        @click="remove(i)"
      >
        <X />
      </Button>
    </div>
    <Button
      v-if="!readonly"
      :id="inputId"
      type="button"
      variant="ghost"
      size="sm"
      class="justify-self-start text-primary-text"
      :aria-label="columnFilters ? 'Add filter' : `Add ${label}`"
      @click="model = [...rows, { name: '', value: '' }]"
    >
      <Plus /> {{ columnFilters ? 'Add filter' : 'Add' }}
    </Button>
  </div>
</template>
