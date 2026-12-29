<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { RefreshCw, Trash2 } from '@lucide/vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import type { LookupPluginChoicesResponse } from '@/gen/wormation/v1/plugin_pb'
import ExpressionModeField from './ExpressionModeField.vue'

type Mapping = { name: string; position: number; value: string; match?: boolean }
const props = defineProps<{
  inputId: string; nodeId: string; runId?: string; readonly?: boolean; match: boolean
  load: () => void; loading: boolean; reason: string; review: boolean
  error?: string; page?: LookupPluginChoicesResponse
}>()
const model = defineModel<unknown>()

function isMapping(row: unknown): row is Mapping {
  return !!row && typeof row === 'object'
    && 'name' in row && typeof row.name === 'string' && !!row.name.trim() && !row.name.includes('{{')
    && 'position' in row && typeof row.position === 'number' && Number.isInteger(row.position) && row.position >= 0
    && 'value' in row && typeof row.value === 'string'
    && (!('match' in row) || typeof row.match === 'boolean')
}
const saved = computed(() => {
  const rows: unknown = model.value ?? []
  if (!Array.isArray(rows) || !rows.every(isMapping)
    || new Set(rows.map(r => r.name)).size !== rows.length) return undefined
  return rows
})
const entries = computed(() => saved.value ?? [])
const headers = computed(() => {
  const page = props.page
  if (!page) return
  const names = page.choices.map(c => c.value)
  if (page.truncated || page.continuation || page.skipped || !names.length
    || new Set(names).size !== names.length || names.some(n => !n.trim() || n.includes('{{'))) return
  return names
})
// Retain only names and positions locally so a saved mapping can be
// restored as an empty editor without fetching headers or changing the draft.
const removed = ref(new Map<string, number>())
const restored = ref(new Map<string, number>())
watch(entries, current => {
  for (const { name } of current) {
    removed.value.delete(name)
    restored.value.delete(name)
  }
})
watch(headers, names => {
  if (!names) return
  restored.value.clear()
  for (const name of removed.value.keys()) {
    const position = names.indexOf(name)
    if (position < 0) removed.value.delete(name)
    else removed.value.set(name, position)
  }
})
const rows = computed<Mapping[]>(() => {
  if (headers.value) {
    return headers.value.map((name, position) => ({
      name, value: '', ...entries.value.find(r => r.name === name), position,
    })).filter(r => !removed.value.has(r.name))
  }
  if (!restored.value.size) return entries.value
  const extra = Array.from(restored.value, ([name, position]) => ({ name, position, value: '' }))
  return [...entries.value, ...extra].sort((a, b) => a.position - b.position)
})
const available = computed(() => Array.from(removed.value.keys(), name => ({ value: name, label: name })))
const missing = computed(() => entries.value.filter(r => headers.value && !headers.value.includes(r.name)))
const moved = computed(() => entries.value.some(r =>
  headers.value?.includes(r.name) && headers.value[r.position] !== r.name))
const selected = computed(() => rows.value.find(r => r.match)?.name)
function save(next: Mapping[]) {
  if (!props.readonly && saved.value) model.value = next.filter(r => r.value !== '' || r.match)
}
function setValue(name: string, value: unknown) {
  if (typeof value === 'string') save(rows.value.map(r => r.name === name ? { ...r, value } : r))
}
function setMatch(name?: string) {
  if (name) save(rows.value.map(r => ({ ...r, match: r.name === name })))
}
function remove(row: Mapping) {
  if (props.readonly) return
  restored.value.delete(row.name)
  removed.value.set(row.name, row.position)
  const next = entries.value.filter(r => r.name !== row.name)
  if (next.length !== entries.value.length) model.value = next
}
function add(name?: string) {
  if (props.readonly || !name) return
  const position = removed.value.get(name)
  if (position === undefined) return
  if (!headers.value) restored.value.set(name, position)
  removed.value.delete(name)
}
</script>

<template>
  <div
    class="grid min-w-0 gap-3 text-xs"
    @focusin.stop
    @dragover.stop
    @drop.stop
  >
    <template v-if="!readonly">
      <Button
        :id="inputId"
        size="sm"
        variant="outline"
        type="button"
        :disabled="loading || !!reason"
        @click="load()"
      >
        <RefreshCw :class="{ 'animate-spin motion-reduce:animate-none': loading }" />
        {{ loading ? 'Loading columns…' : headers || entries.length ? 'Refresh columns' : 'Load columns' }}
      </Button>
      <p
        v-if="reason"
        class="text-muted-foreground"
      >
        {{ reason }}
      </p>
      <template v-else-if="error">
        <p role="alert">
          {{ error }} Check row 1 or use JSON (advanced).
        </p>
        <slot />
      </template>
      <p
        v-else-if="page && !headers"
        role="alert"
      >
        {{ page.truncated || page.continuation ? 'Too many columns to load. Use JSON (advanced).' : 'Give every column a unique, nonempty name in row 1 and try again.' }}
      </p>
      <p
        v-else-if="review && !page && entries.length"
        role="status"
      >
        Refresh columns to check these mappings against the new selection.
      </p>
    </template>
    <div v-if="!saved">
      <p role="alert">
        Invalid saved column mapping. Check the node JSON or reset the mapping.
      </p>
      <Button
        v-if="!readonly"
        variant="outline"
        type="button"
        size="sm"
        @click="model = []"
      >
        Reset mapping
      </Button>
    </div>
    <div v-else-if="moved || missing.length">
      <p role="alert">
        Column positions changed. Values follow their column names.
        <span v-if="missing.length">Columns to remove: {{ missing.map(r => r.name).join(', ') }}.</span>
      </p>
      <Button
        v-if="!readonly"
        variant="outline"
        type="button"
        size="sm"
        @click="save(rows)"
      >
        {{ missing.length ? 'Remove missing mappings and apply order' : 'Apply new column order' }}
      </Button>
    </div>
    <template v-else>
      <div
        v-if="match && rows.length"
        class="grid gap-1"
      >
        <label
          :for="`${inputId}-match`"
          class="font-medium"
        >Column to match on</label>
        <SimpleSelect
          :id="`${inputId}-match`"
          :model-value="selected"
          :options="rows.map(r => ({ value: r.name, label: r.name }))"
          :disabled="readonly"
          placeholder="Choose a unique column"
          @update:model-value="setMatch"
        />
      </div>
      <div
        v-for="row in rows"
        :key="row.name"
        class="grid min-w-0 gap-1 border-t pt-2"
      >
        <div class="flex min-w-0 items-center gap-1">
          <Button
            v-if="!readonly"
            variant="ghost"
            size="icon-xs"
            type="button"
            class="text-muted-foreground hover:text-destructive"
            :aria-label="`Remove ${row.name} from mapping`"
            title="Remove from mapping"
            @click="remove(row)"
          >
            <Trash2 class="size-4" />
          </Button>
          <label
            class="min-w-0 font-medium break-words"
            :for="`${inputId}-${row.position}`"
          >
            {{ row.name }}
            <span
              v-if="match && row.match"
              class="text-muted-foreground"
            > · Match value</span>
          </label>
        </div>
        <ExpressionModeField
          :input-id="`${inputId}-${row.position}`"
          :label="row.name"
          :node-id="nodeId"
          :run-id="runId"
          :model-value="row.value"
          :readonly="readonly"
          placeholder="Enter a value or drag a field"
          @update:model-value="setValue(row.name, $event)"
        />
      </div>
      <SimpleSelect
        v-if="!readonly && available.length"
        :key="available.length"
        aria-label="Add column"
        placeholder="Add column"
        :options="available"
        @update:model-value="add"
      />
    </template>
  </div>
</template>
