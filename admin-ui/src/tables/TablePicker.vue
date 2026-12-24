<script setup lang="ts">
import { computed, useId } from 'vue'
import SearchableSelect from '@/flow/fields/SearchableSelect.vue'
import TableIcon from './TableIcon.vue'
import type { TableChoice } from './tableChoices'

const props = defineProps<{ label: string; options: TableChoice[]; disabled?: boolean; placeholder: string }>()
const model = defineModel<string>()
const id = useId()
const icons = computed(() => new Map(props.options.map(o => [o.value, o.icon])))
</script>

<template>
  <SearchableSelect
    :id="id"
    v-model="model"
    role="combobox"
    omit-value-from-search
    :label="label"
    :options="options"
    :disabled="disabled"
    :placeholder="placeholder"
    class="h-auto min-h-8 whitespace-normal py-1.5 text-left"
  >
    <template
      v-for="slot in ['selected', 'option']"
      :key="slot"
      #[slot]="{ option }"
    >
      <span class="flex min-w-0 items-start gap-2">
        <TableIcon
          :icon="icons.get(option.value)"
          class="mt-0.5 size-4 shrink-0"
        />
        <span class="min-w-0 wrap-anywhere">
          {{ option.label }}
          <span class="block text-xs font-normal text-muted-foreground">
            {{ option.description }}
          </span>
        </span>
      </span>
    </template>
  </SearchableSelect>
</template>
