<script setup lang="ts">
import { computed } from 'vue'

import SimpleSelect from '@/components/SimpleSelect.vue'
import { InternalIndexMode as Mode } from '@/gen/wormation/v1/table_pb'
import { indexHint, isIndexable, MAX_INDEXES, supportsIndex, type Kind } from '@/tables/values'

const props = defineProps<{
  kind: Kind
  /** The saved mode. Omit it for a new column. */
  current?: Mode
  /** Columns of the table that already have a managed index. */
  indexedCount: number
  disabled?: boolean
}>()
const mode = defineModel<Mode>({ required: true })

const full = computed(() => props.indexedCount >= MAX_INDEXES && (props.current ?? Mode.NONE) === Mode.NONE)
const options = computed(() => [
  { value: Mode.NONE, label: 'None' },
  { value: Mode.STANDARD, label: 'Standard' },
  { value: Mode.UNIQUE, label: 'Unique' },
].map(({ value, label }) => ({
  value: String(value),
  label,
  disabled: value !== Mode.NONE && (full.value || !supportsIndex(props.kind, value)),
})))
const notice = computed(() => {
  if (props.current === undefined || mode.value === props.current) return ''
  if (mode.value === Mode.UNIQUE) return 'Existing duplicates prevent this change. Future duplicate writes will fail. Empty cells may repeat. All rows remain.'
  if (props.current === Mode.UNIQUE) return 'Duplicate values will be allowed again. All rows remain.'
  return ''
})
</script>

<template>
  <div class="space-y-1 text-sm">
    <p class="font-medium">
      Index <span
        v-if="isIndexable(kind)"
        class="font-normal text-muted-foreground"
      >(optional)</span>
    </p>
    <div
      class="grid gap-x-3 gap-y-1"
      :class="{ 'sm:grid-cols-[2fr_3fr]': isIndexable(kind) }"
    >
      <SimpleSelect
        v-if="isIndexable(kind)"
        :model-value="String(mode)"
        :options="options"
        size="default"
        :disabled="disabled"
        aria-label="Index"
        aria-describedby="column-index-hint"
        @update:model-value="mode = Number($event)"
      />
      <div
        id="column-index-hint"
        class="text-xs leading-4 text-muted-foreground"
      >
        <p>{{ indexHint(kind) }}</p>
        <p v-if="full && isIndexable(kind)">
          This table already has eight indexed columns. Remove an index to add another.
        </p>
        <p v-else-if="isIndexable(kind)">
          Building blocks writes. Indexes use storage and slow writes. Up to eight per table.
        </p>
      </div>
    </div>
    <p
      role="status"
      class="text-xs leading-4 font-medium empty:hidden"
    >
      {{ notice }}
    </p>
  </div>
</template>
