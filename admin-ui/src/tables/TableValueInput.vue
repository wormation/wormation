<script setup lang="ts">
import { computed } from 'vue'

import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import TableColorInput from '@/tables/TableColorInput.vue'
import TableLinkPicker from '@/tables/TableLinkPicker.vue'
import TableRatingMarks from '@/tables/TableRatingMarks.vue'
import TableCollectionInput from './TableCollectionInput.vue'
import { checkboxIcon, isCollection, Kind, selectOptions } from '@/tables/values'
import { InternalRatingGlyph, type InternalColumnSpec } from '@/gen/wormation/v1/table_pb'

const props = defineProps<{ spec: InternalColumnSpec; label: string; id?: string; disabled?: boolean; linkLabel?: string; filter?: boolean }>()
const model = defineModel<string>({ required: true })
const presentation = computed(() => props.spec.settings?.presentation)
const rating = computed(() => presentation.value?.case === 'rating' ? presentation.value.value : undefined)
const ratingMax = computed(() => props.filter ? 10 : rating.value?.max ?? 5)
const palette = computed(() => presentation.value?.case === 'color' ? presentation.value.value.swatches : [])
const checkbox = computed(() => presentation.value?.case === 'checkbox' ? presentation.value.value : undefined)
const options = computed(() => selectOptions(props.spec)
  .filter(({ key, archived }) => props.filter || !archived || key === model.value)
  .map(({ key, label, archived }) => ({
    value: key, label: archived ? `${label} (Archived)` : label, disabled: archived && !props.filter,
  })))
const colors = computed(() => new Map(selectOptions(props.spec).map(({ key, color }) => [key, color])))
const inputType = computed(() => {
  switch (props.spec.kind) {
    case Kind.URL: return 'url'
    case Kind.PHONE: return 'tel'
    case Kind.INT:
    case Kind.FLOAT: return 'number'
    case Kind.DATE: return 'date'
    case Kind.DATETIME: return 'datetime-local'
    case Kind.TIME: return 'time'
    default: return 'text'
  }
})
const booleans = [{ value: 'false', label: 'No' }, { value: 'true', label: 'Yes' }]
</script>

<template>
  <TableCollectionInput
    v-if="isCollection(spec.kind)"
    :id="id"
    v-model="model"
    :label="label"
    :spec="spec"
    :disabled="disabled"
    :filter="filter"
  />
  <TableLinkPicker
    v-else-if="spec.kind === Kind.LINK"
    v-model="model"
    :table="spec.targetTable"
    :label-column="spec.labelColumn"
    :aria-label="linkLabel"
    :disabled="disabled"
  />
  <div
    v-else-if="spec.kind === Kind.RATING"
    class="space-y-1"
  >
    <Input
      :id="id"
      :model-value="model"
      type="number"
      step="1"
      min="1"
      :max="ratingMax"
      :aria-label="label"
      :disabled="disabled"
      placeholder="Unrated"
      @update:model-value="model = String($event)"
    />
    <TableRatingMarks
      v-if="!filter"
      :value="Number(model)"
      :max="ratingMax"
      :glyph="rating?.glyph ?? InternalRatingGlyph.STAR"
      :color="rating?.color"
      :disabled="disabled"
      editable
      @select="model = String($event)"
    />
  </div>
  <TableColorInput
    v-else-if="spec.kind === Kind.COLOR"
    :id="id"
    v-model="model"
    :label="label"
    :disabled="disabled"
    :swatches="palette"
  />
  <SimpleSelect
    v-else-if="spec.kind === Kind.SINGLE_SELECT"
    :id="id"
    :model-value="model || undefined"
    :options="options"
    :aria-label="label"
    :disabled="disabled"
    placeholder="Choose an option"
    @update:model-value="model = $event ?? ''"
  >
    <template #selected="{ option }">
      <span class="flex min-w-0 items-center gap-1.5">
        <span
          v-if="colors.get(option.value)"
          class="size-3 shrink-0 rounded-sm border"
          :style="{ backgroundColor: colors.get(option.value) }"
          aria-hidden="true"
        />
        <span class="truncate">{{ option.label }}</span>
      </span>
    </template>
    <template #option="{ option }">
      <span class="flex items-center gap-1.5">
        <span
          v-if="colors.get(option.value)"
          class="size-3 shrink-0 rounded-sm border"
          :style="{ backgroundColor: colors.get(option.value) }"
          aria-hidden="true"
        />
        {{ option.label }}
      </span>
    </template>
  </SimpleSelect>
  <Button
    v-else-if="checkbox && !filter"
    :id="id"
    type="button"
    role="checkbox"
    variant="outline"
    size="sm"
    :aria-checked="model === '' ? 'mixed' : model === 'true'"
    :aria-label="label"
    :disabled="disabled"
    @click="model = model === 'true' ? 'false' : 'true'"
  >
    <span
      class="grid size-4 place-items-center rounded-sm border"
      :style="{ color: checkbox.color }"
      aria-hidden="true"
    >
      <component
        :is="checkboxIcon(checkbox.glyph)"
        v-if="model === 'true'"
        class="size-3.5"
      />
    </span>
    {{ model === '' ? 'Empty' : model === 'true' ? 'Checked' : 'Unchecked' }}
  </Button>
  <SimpleSelect
    v-else-if="spec.kind === Kind.BOOLEAN"
    :id="id"
    :model-value="model || undefined"
    :options="booleans"
    placeholder="Choose yes or no"
    :aria-label="label"
    :disabled="disabled"
    @update:model-value="model = $event ?? ''"
  />
  <textarea
    v-else-if="spec.kind === Kind.TEXT || spec.kind === Kind.JSON"
    :id="id"
    v-model="model"
    class="min-h-16 w-full rounded-md border bg-background px-3 py-2 text-sm"
    :class="{ 'font-mono': spec.kind === Kind.JSON }"
    :aria-label="label"
    :disabled="disabled"
    :placeholder="spec.kind === Kind.JSON ? 'JSON, including null' : undefined"
  />
  <Input
    v-else
    :id="id"
    :model-value="model"
    :type="inputType"
    :step="spec.kind === Kind.INT ? '1' : 'any'"
    :aria-label="label"
    :disabled="disabled"
    :maxlength="spec.kind === Kind.VARCHAR ? spec.length : undefined"
    :placeholder="spec.kind === Kind.TIMESTAMP ? '2028-02-29T12:31:45+01:00' : spec.kind === Kind.DURATION ? 'Whole milliseconds' : spec.kind === Kind.PERCENTAGE ? 'Percentage points' : undefined"
    @update:model-value="model = String($event)"
  />
</template>
