<script setup lang="ts">
import { X } from '@lucide/vue'
import { computed } from 'vue'
import FormFieldRow from '@/components/FormFieldRow.vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import type { Config, PluginOption } from '../schema'
import FieldInput from './FieldInput.vue'

const props = defineProps<{ fields: PluginOption[]; config: Config; nodeId: string; readonly?: boolean }>()
const emit = defineEmits<{ change: [config: Config, edited: string] }>()
const groups = computed(() => {
  const grouped = new Map<string, PluginOption[]>()
  for (const field of props.fields) {
    const list = grouped.get(field.optionGroup) ?? []
    list.push(field)
    grouped.set(field.optionGroup, list)
  }
  return Array.from(grouped, ([label, fields]) => ({
    label, fields, active: fields.some(f => Object.hasOwn(props.config, f.name)),
  }))
})
const active = computed(() => groups.value.filter(g => g.active))
const available = computed(() => groups.value.filter(g => !g.active).map(({ label }) => ({ label, value: label })))

function toggle(label: string | undefined, add: boolean) {
  const group = groups.value.find(g => g.label === label)
  const first = group?.fields[0]
  if (!group || !first || props.readonly || group.active === add) return
  const next = { ...props.config }
  for (const field of group.fields) {
    if (add) next[field.name] = field.initial ?? field.default ?? null
    else delete next[field.name]
  }
  emit('change', next, first.name)
}
</script>

<template>
  <section
    v-if="!readonly || active.length"
    aria-label="Options"
    class="grid min-w-0 gap-3 border-t pt-3"
  >
    <h3 class="text-sm font-medium">
      Options
    </h3>
    <fieldset
      v-for="group in active"
      :key="group.label"
      class="grid min-w-0 gap-3 rounded-md border p-3"
      :disabled="readonly"
    >
      <legend class="px-1 text-xs font-medium">
        {{ group.label }}
        <Button
          v-if="!readonly"
          type="button"
          size="icon-sm"
          variant="ghost"
          :aria-label="`Remove ${group.label}`"
          @click="toggle(group.label, false)"
        >
          <X />
        </Button>
      </legend>
      <FormFieldRow
        v-for="field in group.fields"
        :key="field.name"
        v-slot="{ control }"
        :input-id="`${nodeId}-${field.name}`"
        :label="field.label"
        :description="field.description"
        :inline="field.type === 'boolean'"
      >
        <FieldInput
          :field="field"
          :control="control"
          :node-id="nodeId"
          :input-id="`${nodeId}-${field.name}`"
          :readonly="readonly"
          :model-value="config[field.name] ?? field.default"
          @update:model-value="emit('change', { ...config, [field.name]: $event ?? null }, field.name)"
        />
      </FormFieldRow>
    </fieldset>
    <SimpleSelect
      v-if="!readonly && available.length"
      :key="JSON.stringify(available)"
      aria-label="Add option"
      placeholder="Add option"
      :options="available"
      @update:model-value="toggle($event, true)"
    />
  </section>
</template>
