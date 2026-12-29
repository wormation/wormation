<script setup lang="ts">
import { computed, type AriaAttributes } from 'vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import SearchableSelect from './SearchableSelect.vue'
import TimezoneSelect from '@/components/TimezoneSelect.vue'
import { Input } from '@/components/ui/input'
import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import { Textarea } from '@/components/ui/textarea'

import type { Field } from '../schema'
import { useEditorTimezone } from '../timezone'
import AssignmentsField from './AssignmentsField.vue'
import ConditionsField from './ConditionsField.vue'
import FakerFields from './FakerFields.vue'
import KeyValueField from './KeyValueField.vue'
import TemplateKeyValueField from './TemplateKeyValueField.vue'
import RulesField from './RulesField.vue'

const props = defineProps<{ field: Field; inputId: string; nodeId: string; runId?: string; readonly?: boolean; inheritTimezone?: boolean; control?: AriaAttributes; templateKeyValues?: boolean }>()
const timezone = useEditorTimezone()
// Field values are untyped JSON; each widget narrows what it accepts.
// eslint-disable-next-line @typescript-eslint/no-explicit-any
const model = defineModel<any>()

// Older forms could replace the list with a string, then spread it into
// characters on Add. Keep real rows and only repair the draft on request.
const repairedRows = computed(() => {
  const value: unknown = model.value
  if (props.field.type !== 'keyValue' || value == null) return
  if (!Array.isArray(value)) return []
  const entries: unknown[] = value
  const rows = entries.filter(row => typeof row === 'object' && row !== null && !Array.isArray(row))
  return rows.length === entries.length ? undefined : rows
})

function setNumber(v: string | number) {
  const n = typeof v === 'number' ? v : Number.parseFloat(v)
  model.value = v === '' || Number.isNaN(n) ? undefined : n
}
function setTimezone(value: string) {
  model.value = props.inheritTimezone && value === 'flow' ? undefined : value
}
</script>

<template>
  <TimezoneSelect
    v-if="field.type === 'string' && field.widget === 'timezone'"
    :id="inputId"
    :model-value="model ?? (inheritTimezone ? 'flow' : '')"
    :inherit="inheritTimezone ? { value: 'flow', zone: timezone.effective } : undefined"
    :label="field.label"
    :clearable="field.clearable"
    :disabled="readonly"
    @update:model-value="setTimezone"
  />
  <Input
    v-else-if="field.type === 'string'"
    v-bind="control"
    :id="inputId"
    v-model="model"
    :placeholder="field.placeholder"
    class="h-8"
  />
  <Textarea
    v-else-if="field.type === 'text' || field.type === 'code'"
    v-bind="control"
    :id="inputId"
    :model-value="field.type === 'code' && typeof model === 'object' && model !== null ? JSON.stringify(model, null, 2) : field.type === 'text' && Array.isArray(model) ? model.join('\n') : model"
    :placeholder="field.placeholder"
    :class="{ 'font-mono text-xs': field.type === 'code' }"
    rows="4"
    @update:model-value="model = $event"
  />
  <Input
    v-else-if="field.type === 'number'"
    v-bind="control"
    :id="inputId"
    :placeholder="field.placeholder"
    type="number"
    step="any"
    :model-value="model ?? ''"
    class="h-8"
    @update:model-value="setNumber"
  />
  <input
    v-else-if="field.type === 'boolean' && field.widget === 'checkbox'"
    v-bind="control"
    :id="inputId"
    v-model="model"
    type="checkbox"
    class="size-4 accent-primary"
    :disabled="readonly"
  >
  <Switch
    v-else-if="field.type === 'boolean'"
    v-bind="control"
    :id="inputId"
    :disabled="readonly"
    :model-value="!!model"
    @update:model-value="model = $event"
  />
  <SearchableSelect
    v-else-if="field.type === 'select' && field.searchable"
    v-bind="control"
    :id="inputId"
    v-model="model"
    :label="field.label"
    :disabled="readonly"
    :placeholder="field.placeholder"
    :options="field.options ?? []"
  />
  <SimpleSelect
    v-else-if="field.type === 'select'"
    v-bind="control"
    :id="inputId"
    v-model="model"
    :disabled="readonly"
    :placeholder="field.placeholder"
    :options="field.options ?? []"
  />
  <div
    v-else-if="repairedRows"
    class="grid justify-items-start gap-2"
  >
    <p
      role="alert"
      class="text-xs text-destructive"
    >
      This field needs a list of name and value pairs. Removing invalid entries keeps any valid rows.
    </p>
    <Button
      v-if="!readonly"
      :id="inputId"
      type="button"
      size="sm"
      variant="outline"
      :aria-label="`Remove invalid entries from ${field.label}`"
      @click="model = repairedRows"
    >
      Remove invalid entries
    </Button>
  </div>
  <TemplateKeyValueField
    v-else-if="field.type === 'keyValue' && templateKeyValues"
    v-model="model"
    :column-filters="field.widget === 'columnFilters'"
    :array-binding="field.runtimeType === 'array'"
    :input-id="inputId"
    :node-id="nodeId"
    :run-id="runId"
    :readonly="readonly"
    :control="control"
    :label="field.label"
  />
  <KeyValueField
    v-else-if="field.type === 'keyValue'"
    v-model="model"
    :input-id="inputId"
    :control="control"
    :label="field.label"
  />
  <ConditionsField
    v-else-if="field.type === 'conditions'"
    v-model="model"
    :operators="field.operators"
    :input-id="inputId"
    :node-id="nodeId"
    :run-id="runId"
    :readonly="readonly"
  />
  <AssignmentsField
    v-else-if="field.type === 'assignments'"
    v-model="model"
    :node-id="nodeId"
    :run-id="runId"
    :readonly="readonly"
  />
  <FakerFields
    v-else-if="field.type === 'fakerFields'"
    v-model="model"
    :input-id="inputId"
    :generators="field.generators ?? []"
    :max-fields="field.maxFields"
    :readonly="readonly"
  />
  <RulesField
    v-else-if="field.type === 'rules'"
    v-model="model"
    :operators="field.operators"
    :input-id="inputId"
    :node-id="nodeId"
    :run-id="runId"
    :readonly="readonly"
  />
  <p
    v-else
    role="status"
    class="text-xs text-destructive wrap-anywhere"
  >
    Unsupported field type “{{ field.type }}”. The saved value is unchanged.
  </p>
</template>
