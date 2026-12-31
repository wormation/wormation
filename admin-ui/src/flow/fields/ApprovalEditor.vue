<script setup lang="ts">
import { useEventListener } from '@vueuse/core'
import { inject, ref, shallowRef, watch } from 'vue'
import { Button } from '@/components/ui/button'
import { outputKey, quickAddKey } from '../quickAdd'
import ExpressionModeField from './ExpressionModeField.vue'
import ReorderHandle from './ReorderHandle.vue'

const props = defineProps<{ nodeId: string; runId?: string; readonly?: boolean; value: unknown }>()
const emit = defineEmits<{ change: [value: unknown] }>()
const graph = inject(quickAddKey, undefined)
function connected(key: string, index: number) {
  // A new key may temporarily match another port while the author types.
  return draft.value.outcomes.findIndex(o => o.key === key) === index &&
    !names.has(key) && graph?.connectedOutputs.value.has(outputKey(props.nodeId, key))
}
const names = new Map([['approved', 'Approve'], ['rejected', 'Reject'], ['timeout', 'Timeout']])
const kinds = new Map([['text', 'Short text'], ['longText', 'Long text'], ['number', 'Number'], ['choice', 'Single choice'], ['checkbox', 'Checkbox'], ['date', 'Date']])
function object(v: unknown): v is Record<string, unknown> {
  return !!v && typeof v === 'object' && !Array.isArray(v)
}
function rows(value: unknown): Record<string, unknown>[] {
  return Array.isArray(value) ? value.filter(object) : []
}
function text(value: unknown) { return typeof value === 'string' ? value : '' }
function field(f: Record<string, unknown> = {}) {
  return { key: text(f.key), label: text(f.label), kind: text(f.kind) || 'text', required: f.required === true,
    min: typeof f.min === 'number' ? f.min : undefined, max: typeof f.max === 'number' ? f.max : undefined,
    choices: rows(f.choices).map(c => ({ key: text(c.key), label: text(c.label) })) }
}
function outcome(o: Record<string, unknown>) {
  return { key: text(o.key), label: text(o.label), description: text(o.description), fields: rows(o.fields).map(field) }
}
function read(source: unknown) {
  const r = object(source) ? source : {}
  const list = rows(r.outcomes).map(outcome)
  const fixed = (key: string) => list.find(o => o.key === key && o.label === names.get(key)) ?? outcome({ key, label: names.get(key) })
  const approve = fixed('approved')
  const reject = fixed('rejected')
  const timeout = fixed('timeout')
  const custom = list.filter(o => o !== approve && o !== reject && o !== timeout)
  return { description: text(r.description), includeAnswers: r.includeAnswers === true,
    details: rows(r.details).map(d => ({ label: text(d.label), value: text(d.value) })),
    outcomes: [approve, reject, ...custom, timeout] }
}
const draft = ref(read(props.value))
let previous = JSON.stringify(draft.value)
watch(() => props.value, v => {
  const next = read(v)
  const serialized = JSON.stringify(next)
  if (serialized !== previous) {
    previous = serialized
    draft.value = next
  }
}, { deep: true })
watch(draft, v => {
  const serialized = JSON.stringify(v)
  if (serialized === previous || props.readonly) return
  previous = serialized
  emit('change', read(v))
}, { deep: true })
function changeKind(f: ReturnType<typeof field>) {
  f.min = f.max = undefined
  f.choices = f.kind === 'choice' ? [{ key: '', label: '' }, { key: '', label: '' }] : []
}
function bound(event: Event) {
  const input = event.target
  return input instanceof HTMLInputElement && Number.isFinite(input.valueAsNumber) ? input.valueAsNumber : undefined
}
// Keys in incomplete drafts can be empty, duplicated or edited mid-session.
const ids = new WeakMap<object, number>()
let nextId = 0
function rowId(row: object) {
  const id = ids.get(row) ?? ++nextId
  ids.set(row, id)
  return id
}

function movable(list: object[], index: number) {
  if (props.readonly || !list[index]) return false
  // Approve, Reject and Timeout are fixed. Their inputs are still movable.
  return list === draft.value.outcomes
    ? list.length > 4 && index >= 2 && index < list.length - 1
    : list.length > 1
}

function move<T extends object>(list: T[], from: number, to: number) {
  if (from === to || !movable(list, from) || !movable(list, to)) return
  list.splice(to, 0, ...list.splice(from, 1))
}

const drag = shallowRef<{ list: object[]; row: object }>()
const destination = shallowRef<object>()
function start(event: DragEvent, list: object[], index: number) {
  if (!event.dataTransfer || !movable(list, index)) return
  event.dataTransfer.effectAllowed = 'move'
  event.dataTransfer.setData('application/x-wormation-approval-row', String(index))
  drag.value = { list, row: list[index] }
}
function clearDrag() {
  drag.value = undefined
  destination.value = undefined
}
useEventListener('dragend', clearDrag)

// Only the originating list captures the drag. Nested lists and expression
// editors still receive their own drops.
function dropTarget(list: object[], index: number) {
  const active = drag.value
  if (!active || active.list !== list || !movable(list, index)) return {}
  const row = list[index]
  const from = list.indexOf(active.row)
  return {
    class: row === active.row ? 'opacity-50' : destination.value === row
      ? (from > index ? 'insert-before' : 'insert-after') : '',
    onDragoverCapture(event: DragEvent) {
      event.preventDefault()
      event.stopPropagation()
      if (event.dataTransfer) event.dataTransfer.dropEffect = 'move'
      destination.value = row
    },
    onDragleave(event: DragEvent) {
      if (event.currentTarget instanceof Node && event.relatedTarget instanceof Node
        && event.currentTarget.contains(event.relatedTarget)) return
      if (destination.value === row) destination.value = undefined
    },
    onDropCapture(event: DragEvent) {
      event.preventDefault()
      event.stopPropagation()
      clearDrag()
      move(list, from, index)
    },
  }
}
</script>

<template>
  <fieldset
    class="review grid min-w-0 gap-3 text-sm"
    :disabled="readonly"
    @focusin.stop
    @drop.stop="clearDrag"
  >
    <p class="text-xs text-muted-foreground">
      One review covers the whole batch. $json uses the first item. Descriptions and detail values are saved when the request opens. Reviewers must sign in to Approvals.
    </p>
    <strong>Request description</strong>
    <ExpressionModeField
      :input-id="`${nodeId}-review`"
      label="Request description"
      multiline
      :node-id="nodeId"
      :run-id="runId"
      :readonly="readonly"
      prefer-expression
      :model-value="draft.description"
      @update:model-value="draft.description = text($event)"
    />
    <div
      v-for="(d, i) in draft.details"
      :key="i"
      class="grid gap-2 border-t pt-2"
    >
      <label>Detail label<input
        v-model="d.label"
        maxlength="80"
      ></label>
      <ExpressionModeField
        :input-id="`${nodeId}-detail-${i}`"
        :label="`Detail ${i + 1} value`"
        :node-id="nodeId"
        :run-id="runId"
        :readonly="readonly"
        prefer-expression
        :model-value="d.value"
        @update:model-value="d.value = text($event)"
      />
      <div>
        <Button
          v-if="i"
          variant="ghost"
          size="sm"
          @click="move(draft.details, i, i - 1)"
        >
          Move up
        </Button>
        <Button
          variant="ghost"
          size="sm"
          @click="draft.details.splice(i, 1)"
        >
          Remove detail
        </Button>
      </div>
    </div>
    <Button
      size="sm"
      variant="outline"
      :disabled="draft.details.length >= 12"
      @click="draft.details.push({ label: '', value: '' })"
    >
      Add detail
    </Button>
    <label><input
      v-model="draft.includeAnswers"
      type="checkbox"
      :disabled="draft.outcomes.some(o => o.fields.length)"
    > One response per batch</label>
    <p class="text-xs text-muted-foreground">
      {{ draft.includeAnswers ? 'Update downstream mappings: one item contains decision.outcome, decision.answers and the original items array. Remove all fields to switch back.' : 'Forward original items unchanged. Enable one response per batch to collect answers.' }}
    </p>
    <p class="text-xs">
      Use unique lowercase keys starting with a letter, then letters, digits or underscores (up to 32 characters). Connect each new decision to a step.
    </p>
    <details
      v-for="(o, i) in draft.outcomes"
      :key="rowId(o)"
      v-bind="dropTarget(draft.outcomes, i)"
      class="relative min-w-0 space-y-3 border-t pt-2"
    >
      <summary class="cursor-pointer font-semibold">
        <ReorderHandle
          v-if="movable(draft.outcomes, i)"
          :label="`decision ${o.label || i - 1}`"
          @start="start($event, draft.outcomes, i)"
          @move="move(draft.outcomes, i, i + $event)"
        />
        {{ o.label || 'New decision' }} · {{ o.key || 'No key' }}
      </summary>
      <template v-if="i >= 2 && i < draft.outcomes.length - 1">
        <label>Decision label<input
          v-model="o.label"
          maxlength="80"
        ></label>
        <label>Output key<input
          v-model="o.key"
          maxlength="32"
          :disabled="connected(o.key, i)"
        ></label>
        <p
          v-if="connected(o.key, i)"
          class="text-xs"
        >
          Disconnect this port to change its key or remove it.
        </p>
        <Button
          variant="ghost"
          size="sm"
          :disabled="connected(o.key, i)"
          @click="draft.outcomes.splice(i, 1)"
        >
          Remove decision
        </Button>
      </template>
      <p>Outcome description</p>
      <ExpressionModeField
        :input-id="`${nodeId}-outcome-${rowId(o)}`"
        :label="`${o.label} description`"
        multiline
        :node-id="nodeId"
        :run-id="runId"
        :readonly="readonly"
        prefer-expression
        :model-value="o.description"
        @update:model-value="o.description = text($event)"
      />
      <template v-if="draft.includeAnswers && o.key !== 'timeout'">
        <fieldset
          v-for="(f, j) in o.fields"
          :key="rowId(f)"
          v-bind="dropTarget(o.fields, j)"
          class="relative grid min-w-0 gap-2 rounded-md border p-2"
        >
          <legend>
            <ReorderHandle
              v-if="movable(o.fields, j)"
              :label="`input ${f.label || j + 1}`"
              @start="start($event, o.fields, j)"
              @move="move(o.fields, j, j + $event)"
            />
            Input {{ j + 1 }}
          </legend>
          <label>Field label<input
            v-model="f.label"
            maxlength="80"
          ></label>
          <label>Field key<input
            v-model="f.key"
            maxlength="32"
          ></label>
          <label>Type<select
            v-model="f.kind"
            @change="changeKind(f)"
          ><option
            v-for="[key, label] in kinds"
            :key="key"
            :value="key"
          >{{ label }}</option></select></label>
          <label><input
            v-model="f.required"
            type="checkbox"
          > Required</label>
          <template v-if="f.kind === 'number'">
            <label>Minimum<input
              type="number"
              step="any"
              :value="f.min"
              @input="f.min = bound($event)"
            ></label>
            <label>Maximum<input
              type="number"
              step="any"
              :value="f.max"
              @input="f.max = bound($event)"
            ></label>
          </template>
          <template v-if="f.kind === 'choice'">
            <div
              v-for="(c, k) in f.choices"
              :key="rowId(c)"
              v-bind="dropTarget(f.choices, k)"
              class="relative grid min-w-0 grid-cols-[auto_minmax(0,1fr)] items-start gap-x-1"
            >
              <ReorderHandle
                v-if="movable(f.choices, k)"
                class="row-span-3"
                :label="`option ${c.label || k + 1}`"
                @start="start($event, f.choices, k)"
                @move="move(f.choices, k, k + $event)"
              />
              <label class="col-start-2">Option key<input
                v-model="c.key"
                maxlength="80"
              ></label>
              <label class="col-start-2">Option label<input
                v-model="c.label"
                maxlength="80"
              ></label>
              <Button
                class="col-start-2 justify-self-start"
                variant="ghost"
                size="sm"
                :disabled="f.choices.length <= 2"
                @click="f.choices.splice(k, 1)"
              >
                Remove option
              </Button>
            </div>
            <Button
              variant="outline"
              size="sm"
              :disabled="f.choices.length >= 20"
              @click="f.choices.push({ key: '', label: '' })"
            >
              Add option
            </Button>
          </template>
          <Button
            variant="ghost"
            size="sm"
            @click="o.fields.splice(j, 1)"
          >
            Remove field
          </Button>
        </fieldset>
        <Button
          variant="outline"
          size="sm"
          :disabled="o.fields.length >= 8"
          @click="o.fields.push(field())"
        >
          Add field
        </Button>
      </template>
    </details>
    <Button
      variant="outline"
      size="sm"
      :disabled="draft.outcomes.length >= 7"
      @click="draft.outcomes.splice(-1, 0, outcome({}))"
    >
      Add decision
    </Button>
  </fieldset>
</template>

<style scoped>
.insert-before::before, .insert-after::after {
  content: '';
  position: absolute;
  pointer-events: none;
  inset-inline: 0;
  height: 2px;
  border-radius: var(--radius);
  background: var(--primary);
}
.insert-before::before { top: -4px; }
.insert-after::after { bottom: -4px; }
.review label { display: block; }
.review label > :is(input:not([type=checkbox]), select) { display: block; margin-top: .25rem; width: 100%; padding: .375rem; background: var(--background); border: 1px solid var(--input); border-radius: var(--radius); }
</style>
