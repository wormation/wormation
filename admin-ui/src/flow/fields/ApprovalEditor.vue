<script setup lang="ts">
import { inject, ref, watch } from 'vue'
import { Button } from '@/components/ui/button'
import { outputKey, quickAddKey } from '../quickAdd'
import ExpressionModeField from './ExpressionModeField.vue'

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
function move<T>(items: T[], i: number) {
  items.splice(i - 1, 0, ...items.splice(i, 1))
}
</script>

<template>
  <fieldset
    class="review grid min-w-0 gap-3 text-sm"
    :disabled="readonly"
    @focusin.stop
    @drop.stop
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
          @click="move(draft.details, i)"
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
      :key="i"
      class="min-w-0 space-y-3 border-t pt-2"
    >
      <summary class="cursor-pointer font-semibold">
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
          v-if="i > 2"
          variant="ghost"
          size="sm"
          @click="move(draft.outcomes, i)"
        >
          Move up
        </Button>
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
        :input-id="`${nodeId}-outcome-${i}`"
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
          :key="j"
          class="grid gap-2 rounded-md border p-2"
        >
          <legend>Input {{ j + 1 }}</legend>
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
              :key="k"
            >
              <label>Option key<input
                v-model="c.key"
                maxlength="80"
              ></label>
              <label>Option label<input
                v-model="c.label"
                maxlength="80"
              ></label>
              <Button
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
            v-if="j"
            variant="ghost"
            size="sm"
            @click="move(o.fields, j)"
          >
            Move up
          </Button>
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
.review label { display: block; }
.review label > :is(input:not([type=checkbox]), select) { display: block; margin-top: .25rem; width: 100%; padding: .375rem; background: var(--background); border: 1px solid var(--input); border-radius: var(--radius); }
</style>
