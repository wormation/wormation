<script setup lang="ts">
import { computed, ref } from 'vue'
import { ArrowDown, ArrowUp, ChevronRight, Copy, Plus, Trash2 } from '@lucide/vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import ExpressionButton from './ExpressionButton.vue'
import { problem, questions, type Kind, type Question } from './decisions'
import type { Config } from '../schema'

const props = defineProps<{
  config: Config
  routing: boolean
  single: boolean
  nodeId: string
  runId?: string
  readonly?: boolean
}>()
const emit = defineEmits<{ change: [patch: Config] }>()
const open = ref(0)
const kinds: Record<Kind, string> = { predicate: 'Yes/No', choice: 'Choice', score: 'Score' }
const list = computed(() => questions(props.config) ?? [])
const route = computed(() => String(props.config.routeBy ?? ''))
const selected = computed(() =>
  list.value.find((q) => q.name && q.name === route.value && q.type !== 'score'),
)
const minimum = computed(() => Number(props.config.minProbability ?? 0.8))
const uncertain = computed(() => props.config.uncertainOutput === true)
const predicate = computed(() => props.single || selected.value?.type === 'predicate')
const threshold = computed(() => (uncertain.value ? `${Number((minimum.value * 100).toFixed(6))}%` : '50%'))
function save(next: Question[], routeBy = route.value) {
  if (!props.readonly) emit('change', { questions: next, routeBy })
}
function replace(i: number, next: Question) {
  const prev = list.value[i]
  let name = route.value
  if ((name && prev.name === name) || (name === '!' && !prev.name)) {
    name = prev.type !== next.type ? `!${name}` : next.name || '!'
  }
  save(
    list.value.map((q, index) => (i === index ? next : q)),
    name,
  )
}
function changeType(i: number, q: Question, type: Kind) {
  const base = { name: q.name, instructions: q.instructions }
  if (type === 'choice') replace(i, { ...base, type, options: [{ value: '' }, { value: '' }] })
  else if (type === 'score') replace(i, { ...base, type, levels: [{ label: '' }, { label: '' }] })
  else replace(i, { ...base, type })
}
function add(original?: Question) {
  let n = list.value.length + 1
  while (list.value.some((q) => q.name === `question${n}`)) n++
  open.value = list.value.length
  save([...list.value, { ...(original ?? { type: 'predicate', instructions: '' }), name: `question${n}` }])
}
function move<T>(rows: T[], i: number, delta: number) {
  const copy = rows.slice()
  const [entry] = copy.splice(i, 1)
  if (delta) copy.splice(i + delta, 0, entry)
  return copy
}
function moveQuestion(i: number, delta: number) {
  open.value = i + delta
  const removedRoute = !delta && route.value && list.value[i].name === route.value
  save(move(list.value, i, delta), removedRoute ? `!${route.value}` : route.value)
}
function entries(q: Question) {
  if (q.type === 'predicate') return []
  return q.type === 'choice'
    ? q.options.map((o) => ({ text: o.value, description: o.description ?? '' }))
    : q.levels.map((l) => ({ text: l.label, description: l.description ?? '' }))
}
function setEntries(i: number, q: Question, rows: ReturnType<typeof entries>) {
  if (q.type === 'choice')
    replace(i, { ...q, options: rows.map(({ text, description }) => ({ value: text, description })) })
  if (q.type === 'score')
    replace(i, { ...q, levels: rows.map(({ text, description }) => ({ label: text, description })) })
}
function edit(i: number, q: Question, j: number, patch: { text?: string; description?: string }) {
  setEntries(
    i,
    q,
    entries(q).map((row, idx) => (idx === j ? { ...row, ...patch } : row)),
  )
}
function value(event: Event) {
  const target = event.target
  return target instanceof HTMLSelectElement ||
    target instanceof HTMLTextAreaElement ||
    target instanceof HTMLInputElement
    ? target.value
    : ''
}
</script>
<template>
  <div
    v-if="!routing"
    class="grid min-w-0 gap-2 text-sm"
  >
    <div class="flex items-center justify-between font-medium">
      Questions <span class="text-xs tabular-nums text-muted-foreground">{{ list.length }} / 32</span>
    </div>
    <p
      v-if="!questions(config)"
      role="alert"
    >
      Check the questions in JSON mode.
    </p>
    <article
      v-for="(q, i) in list"
      :key="i"
      class="grid min-w-0 rounded-md border"
      :class="open === i && 'border-primary/50'"
    >
      <button
        type="button"
        class="flex min-w-0 items-center gap-2 p-2 text-left"
        :aria-expanded="open === i"
        @click="open = open === i ? -1 : i"
      >
        <ChevronRight
          class="size-4 shrink-0"
          :class="open === i && 'rotate-90'"
        />
        <span class="truncate font-medium">{{ q.name || 'Name required' }}</span>
        <span class="shrink-0 text-xs text-muted-foreground">{{ kinds[q.type] }}</span>
        <span
          v-if="q.name && route === q.name"
          class="text-xs text-primary-text"
        >Routes the item</span>
        <span
          v-else
          class="truncate text-xs text-muted-foreground"
        >{{ q.instructions }}</span>
      </button>
      <div
        v-if="open === i"
        class="grid min-w-0 gap-3 border-t p-2"
      >
        <div class="flex flex-wrap items-center gap-1">
          <label class="min-w-24 flex-1">Name
            <Input
              :model-value="q.name"
              :disabled="readonly"
              :aria-label="`Question ${i + 1} name`"
              @update:model-value="replace(i, { ...q, name: String($event) })"
            />
          </label>
          <div
            v-if="!readonly"
            class="flex self-end"
          >
            <Button
              size="icon-sm"
              variant="ghost"
              aria-label="Move question up"
              :disabled="!i"
              @click="moveQuestion(i, -1)"
            >
              <ArrowUp />
            </Button>
            <Button
              size="icon-sm"
              variant="ghost"
              aria-label="Move question down"
              :disabled="i === list.length - 1"
              @click="moveQuestion(i, 1)"
            >
              <ArrowDown />
            </Button>
            <Button
              size="icon-sm"
              variant="ghost"
              aria-label="Duplicate question"
              :disabled="list.length >= 32"
              @click="add(q)"
            >
              <Copy />
            </Button>
            <Button
              size="icon-sm"
              variant="ghost"
              aria-label="Remove question"
              @click="moveQuestion(i, 0)"
            >
              <Trash2 />
            </Button>
          </div>
        </div>
        <div class="grid grid-cols-3 gap-1">
          <Button
            v-for="(label, kind) in kinds"
            :key="kind"
            size="sm"
            :variant="q.type === kind ? 'default' : 'outline'"
            :aria-pressed="q.type === kind"
            :disabled="readonly || q.type === kind"
            @click="changeType(i, q, kind)"
          >
            {{ label }}
          </Button>
        </div>
        <label>Instructions
          <textarea
            class="block w-full rounded-md border bg-background p-2"
            :value="q.instructions"
            :disabled="readonly"
            @input="replace(i, { ...q, instructions: value($event) })"
          />
        </label>
        <div
          v-if="!readonly"
          class="justify-self-end -mt-2"
        >
          <ExpressionButton
            :node-id="nodeId"
            :run-id="runId"
            :value="q.instructions"
            @apply="replace(i, { ...q, instructions: $event })"
          />
        </div>
        <template v-if="q.type !== 'predicate'">
          <span class="font-medium">{{ q.type === 'choice' ? 'Options' : 'Levels, lowest first' }}</span>
          <div
            v-for="(entry, j) in entries(q)"
            :key="j"
            class="grid min-w-0 gap-1 border-l-2 pl-2"
          >
            <div class="flex items-center">
              <Input
                :aria-label="`${q.type === 'choice' ? 'Option' : 'Level'} ${j + 1}`"
                :placeholder="q.type === 'choice' ? 'Value' : 'Label'"
                :model-value="entry.text"
                :disabled="readonly"
                @update:model-value="edit(i, q, j, { text: String($event) })"
              />
              <template v-if="!readonly">
                <Button
                  size="icon-sm"
                  variant="ghost"
                  :aria-label="`Move entry ${j + 1} up`"
                  :disabled="!j"
                  @click="setEntries(i, q, move(entries(q), j, -1))"
                >
                  <ArrowUp />
                </Button>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  :aria-label="`Move entry ${j + 1} down`"
                  :disabled="j === entries(q).length - 1"
                  @click="setEntries(i, q, move(entries(q), j, 1))"
                >
                  <ArrowDown />
                </Button>
                <Button
                  size="icon-sm"
                  variant="ghost"
                  :aria-label="`Remove entry ${j + 1}`"
                  :disabled="entries(q).length <= 2"
                  @click="setEntries(i, q, move(entries(q), j, 0))"
                >
                  <Trash2 />
                </Button>
              </template>
            </div>
            <div class="flex items-center">
              <Input
                :aria-label="`Description ${j + 1}`"
                placeholder="Description (optional)"
                :model-value="entry.description"
                :disabled="readonly"
                @update:model-value="edit(i, q, j, { description: String($event) })"
              />
              <ExpressionButton
                v-if="!readonly"
                :node-id="nodeId"
                :run-id="runId"
                :value="entry.description"
                @apply="edit(i, q, j, { description: $event })"
              />
            </div>
          </div>
          <Button
            v-if="!readonly"
            size="sm"
            variant="outline"
            :disabled="entries(q).length >= (q.type === 'choice' ? 50 : 10)"
            @click="setEntries(i, q, [...entries(q), { text: '', description: '' }])"
          >
            <Plus />Add {{ q.type === 'choice' ? 'option' : 'level' }}
          </Button>
        </template>
      </div>
      <p
        v-if="problem(q, list)"
        role="alert"
        class="p-2 text-xs text-destructive"
      >
        {{ problem(q, list) }}
      </p>
    </article>
    <p
      v-if="!list.length && questions(config)"
      role="alert"
      class="text-xs text-destructive"
    >
      Add at least one question.
    </p>
    <Button
      v-if="!readonly"
      size="sm"
      variant="outline"
      :disabled="list.length >= 32"
      @click="add()"
    >
      <Plus />Add question
    </Button>
  </div>
  <div
    v-else
    class="grid min-w-0 gap-3 text-sm"
  >
    <template v-if="!single">
      <label class="grid gap-1 font-medium">Route by
        <select
          class="h-9 w-full min-w-0 rounded-md border bg-background px-2"
          :value="route"
          :disabled="readonly"
          @change="emit('change', { routeBy: value($event) })"
        >
          <option value="">Don't route</option>
          <option
            v-if="route && !selected"
            :value="route"
            disabled
          >
            {{ route.replace(/^!/, '') }} (missing or changed)
          </option>
          <option
            v-for="(q, i) in list"
            :key="i"
            :value="q.name"
            :disabled="!q.name || q.type === 'score'"
          >
            {{ q.name }} ({{ kinds[q.type] }}){{ q.type === 'score' ? ' · Use Switch to route scores' : '' }}
          </option>
        </select>
      </label>
      <p
        v-if="route && !selected"
        role="alert"
        class="text-destructive"
      >
        Choose another question or Don't route.
      </p>
      <p
        v-if="!route"
        class="text-xs text-muted-foreground"
      >
        All items use one output. Use If or Switch to branch on the answers.
      </p>
    </template>
    <template v-if="single || selected">
      <label class="flex items-center gap-2"><input
        type="checkbox"
        :checked="uncertain"
        :disabled="readonly"
        @change="emit('change', { uncertainOutput: !uncertain })"
      >Add an "uncertain" output</label>
      <label
        v-if="uncertain"
        class="grid gap-1"
      >Minimum probability
        <input
          type="number"
          step="any"
          max="1"
          class="h-9 rounded-md border bg-background px-2"
          :value="minimum"
          :disabled="readonly"
          @change="emit('change', { minProbability: Number(value($event)) })"
        >
        <span
          v-if="!(minimum > (predicate ? 0.5 : 0) && minimum <= 1)"
          role="alert"
          class="text-destructive"
        >Enter a value above {{ predicate ? 0.5 : 0 }} and up to 1.</span>
      </label>
      <div class="grid gap-1 border-l-2 border-primary/50 pl-3 text-xs wrap-anywhere">
        <template v-if="predicate">
          <span><strong>true</strong> → Yes at least {{ threshold }} likely</span>
          <span><strong>false</strong> → No {{ uncertain ? 'at least' : 'over' }} {{ threshold }} likely</span>
        </template>
        <template v-else-if="selected?.type === 'choice'">
          <span
            v-for="(o, i) in selected.options"
            :key="i"
          ><strong>{{ o.value }}</strong> → port {{ i }}</span>
        </template>
        <span v-if="uncertain"><strong>uncertain</strong> → below {{ threshold }}, missing probability or declined</span>
        <span v-else>Declined answers cause an item error.</span>
      </div>
    </template>
    <details>
      <summary class="cursor-pointer">
        Output field · {{ config.outputField ?? 'decision' }}
      </summary>
      <Input
        aria-label="Output field"
        :disabled="readonly"
        :model-value="String(config.outputField ?? 'decision')"
        @update:model-value="emit('change', { outputField: String($event) })"
      />
    </details>
  </div>
</template>
