<script setup lang="ts">
import { useEditorTimezone } from '../timezone'
import { computed, inject, nextTick, onBeforeUnmount, ref, watch, watchEffect } from 'vue'
import { ArrowRight, Cable, Database, Maximize2, Trash2, Undo2 } from '@lucide/vue'
import { errorMessage, flowClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import NodeEditorDialog from '@/components/NodeEditorDialog.vue'
import { editorAssistant } from '../assistant'
import { expressionInputPage } from '../dataMapping'
import type { Config } from '../schema'
import { aiCandidates, casts, discover, isField, isRule, key, label, mappingContext, matchFields, tableFields, targetRuleDefaults, type Candidate, type Field, type Rule } from './mapping'
import TargetFields from './TargetFields.vue'
import ExpressionEditor from './ExpressionEditor.vue'

const props = defineProps<{ nodeId: string; config: Config; runId?: string; readonly?: boolean }>()
const timezone = useEditorTimezone()
const emit = defineEmits<{ apply: [Config] }>()
const context = inject(mappingContext)
const destinations = computed(() => context?.value.tables.filter(t => t.direction === 'target') ?? [])
const missingSetup = computed(() => context?.value.unconfiguredOutputs?.join(', '))
const missingInternal = computed(() => context?.value.unconfiguredInternal?.join(', '))
const assistant = inject(editorAssistant)
const page = inject(expressionInputPage)
const samples = computed(() => page?.value?.nodeId === props.nodeId && page.value.runId === props.runId ? page.value.items.slice(0, 10) : [])
const open = ref(false)
let original = ''
watch([() => props.nodeId, () => context?.value.flowId, () => props.readonly], () => {
  open.value = false
  reset()
}, { flush: 'sync' })
const sides = ['source', 'target'] as const
type Side = typeof sides[number]
const fields = ref<Record<Side, Field[]>>({ source: [], target: [] })
const search = ref({ source: '', target: '' })
const sourceName = ref('')
const rules = ref<Rule[]>([])
const history = ref<Rule[][]>([])
const selected = ref<Field>()
const focused = ref('')
const board = ref<HTMLElement>()
const lines = ref<{ d: string; highlighted: boolean }[]>([])
// Use the rendered endpoints, so filtering, expanded rules and independent
// scrolling don't leave wires pointing at the wrong fields.
function draw() {
  const root = board.value
  if (!root || root.clientWidth < 800) { lines.value = []; return }
  const origin = root.getBoundingClientRect()
  const points = new Map<string, DOMRect>()
  for (const element of root.querySelectorAll<HTMLElement>('[data-end]')) {
    const pane = element.closest('section')
    const bounds = pane?.getBoundingClientRect()
    const controls = pane?.querySelector('[data-controls]')?.getBoundingClientRect()
    const box = element.getBoundingClientRect()
    if (bounds && box.top >= (controls?.bottom ?? bounds.top) && box.bottom <= bounds.bottom && element.dataset.end) {
      points.set(element.dataset.end, box)
    }
  }
  const links: typeof lines.value = []
  for (const rule of rules.value) {
    const id = key(rule.to)
    const center = points.get('rule' + id)
    if (!center) continue
    const highlighted = id === focused.value || (!!selected.value && key(selected.value.path) === key(rule.from ?? []))
    function link(a: DOMRect | undefined, b: DOMRect | undefined) {
      if (!a || !b || a.right >= b.left) return
      const x = a.right - origin.left
      const y = a.top + a.height / 2 - origin.top
      const end = b.left - origin.left
      const bottom = b.top + b.height / 2 - origin.top
      const mid = (x + end) / 2
      links.push({ d: `M${x} ${y} C${mid} ${y} ${mid} ${bottom} ${end} ${bottom}`, highlighted })
    }
    if (rule.from) link(points.get('source' + key(rule.from)), center)
    link(center, points.get('target' + id))
  }
  lines.value = links
}
watchEffect(cleanup => {
  const root = board.value
  if (!root || typeof ResizeObserver === 'undefined') return
  let frame = 0
  const schedule = () => { cancelAnimationFrame(frame); frame = requestAnimationFrame(draw) }
  const observer = new ResizeObserver(schedule)
  observer.observe(root)
  const mutations = new MutationObserver(schedule)
  for (const section of root.querySelectorAll('section')) {
    observer.observe(section)
    mutations.observe(section, { attributes: true, childList: true, subtree: true })
  }
  root.addEventListener('scroll', schedule, true)
  cleanup(() => {
    root.removeEventListener('scroll', schedule, true)
    mutations.disconnect()
    observer.disconnect()
    cancelAnimationFrame(frame)
  })
}, { flush: 'post' })
const filter = ref('All')
const pasted = ref('')
const targetRevision = ref(0)
const editingTargets = ref(false)
const showTargetSetup = computed(() => editingTargets.value || !fields.value.target.length)
const rows = ref<unknown[]>([])
const results = ref<unknown[]>([])
const message = ref('')
const busy = ref(false)
const suggestions = ref<Candidate[]>([])
const consent = ref(false)
const refresh = ref<{ side: Side; next: Field[]; changes: string[] }>()
const matched = computed(() => matchFields(fields.value.source, fields.value.target, rules.value))
const draft = computed(() => ({ version: props.config.version ?? 1, rules: rules.value, targets: fields.value.target, sources: fields.value.source }))
const snippets = [
  ['Custom', '$value'], ['Trim', 'trim($value)'], ['Lowercase', 'lower($value)'],
  ['Uppercase', 'upper($value)'], ['Replace', "replace($value, ' ', '-')"],
  ['Split', "split($value, ',')"], ['Join array', "join($value, ', ')"], ['Round', 'round($value)'],
]
function addStep(rule: Rule, event: Event) {
  if (!(event.target instanceof HTMLSelectElement) || !event.target.value) return
  edit(rule, { transforms: [...rule.transforms ?? [], `{{ ${event.target.value} }}`] })
  event.target.selectedIndex = 0
}
function changeStep(rule: Rule, index: number, action: 'up' | 'down' | 'remove' | 'edit', text = '') {
  const steps = [...rule.transforms ?? []]
  const [step] = steps.splice(index, 1)
  if (step === undefined) return
  if (action === 'edit') steps.splice(index, 0, text)
  else if (action !== 'remove') steps.splice(index + (action === 'up' ? -1 : 1), 0, step)
  edit(rule, { transforms: steps })
}
function stepError(rule: Rule, index: number) {
  const marker = `${rule.to.join('.')}: transform ${index + 1} failed`
  return message.value.includes(`${rule.to.join('.')}: invalid transform ${index + 1}`)
    || results.value.some(row => row && typeof row === 'object' && 'error' in row && typeof row.error === 'string' && row.error.endsWith(marker))
}
const targetRule = (f: Field) => rules.value.find(r => key(r.to) === key(f.path))
const available = computed(() => fields.value.target.filter(f => !f.generated && !targetRule(f) && f.type !== 'object'))
const meta = ({ path, type }: Field) => ({ path, type })
const outgoing = computed(() => ({ sources: fields.value.source.map(meta), targets: available.value.map(meta) }))
const invalid = computed(() => rules.value.filter(rule =>
  !fields.value.target.some(t => key(t.path) === key(rule.to) && !t.generated)
  || (rule.from && !fields.value.source.some(s => key(s.path) === key(rule.from ?? [])))))
let request: AbortController | undefined
function reset() {
  request?.abort()
  busy.value = false
  consent.value = false
  message.value = ''
  suggestions.value = []
  results.value = []
}
watch([draft, rows, timezone], reset, { deep: true, flush: 'sync' })
watch(open, value => {
  if (!value) {
    reset()
    rows.value = []
    pasted.value = sourceName.value = ''
  }
})
onBeforeUnmount(reset)
function start() {
  if (props.readonly) return
  const { sources, targets, rules: saved } = props.config
  if ((saved !== undefined && (!Array.isArray(saved) || !saved.every(isRule))) ||
    (props.config.version !== undefined && props.config.version !== 1 && props.config.version !== 2)
    || (props.config.version !== 2 && Array.isArray(saved) && saved.some(rule => isRule(rule) && rule.transforms !== undefined))) {
    message.value = 'Repair invalid rules in the JSON editor first.'
    return
  }
  rows.value = samples.value
  rules.value = Array.isArray(saved) ? saved.filter(isRule) : []
  fields.value = {
    source: Array.isArray(sources) ? sources.filter(isField) : discover(rows.value),
    target: Array.isArray(targets) ? targets.filter(isField) : [],
  }
  for (const field of context?.value.resultFields ?? []) {
    if (!fields.value.source.some(f => key(f.path) === key(field.path))) fields.value.source.push(field)
  }
  for (const rule of rules.value) {
    if (!Array.isArray(targets) && !targetRuleField(rule)) fields.value.target.push({ path: rule.to, type: 'unknown' })
    if (!Array.isArray(sources) && rule.from && !fields.value.source.some(f => key(f.path) === key(rule.from ?? []))) fields.value.source.push({ path: rule.from, type: 'unknown' })
  }
  selected.value = refresh.value = undefined
  editingTargets.value = false
  focused.value = ''
  search.value = { source: '', target: '' }
  filter.value = 'All'
  history.value = []
  original = JSON.stringify(draft.value)
  open.value = true
}
function targetRuleField(rule: Rule) {
  return fields.value.target.find(f => key(f.path) === key(rule.to))
}
async function operation(task: (signal: AbortSignal) => Promise<void>) {
  reset()
  request = new AbortController()
  const { signal } = request
  busy.value = true
  try { await task(signal) } catch (e) { if (!signal.aborted) message.value = errorMessage(e) }
  finally { if (!signal.aborted) busy.value = false }
}
function update(next: Rule[]) {
  history.value = [...history.value.slice(-29), rules.value]
  rules.value = next
}
function edit(rule: Rule, patch: Partial<Rule>) {
  update(rules.value.map(r => r === rule ? { ...r, ...patch } : r))
}
function connect(target: Field) {
  if (!selected.value || target.generated) return
  if (rules.value.length >= 128) { message.value = 'A mapping supports at most 128 rules.'; return }
  if (targetRule(target)) { message.value = 'Remove the existing connection before replacing it.'; return }
  update([...rules.value, { from: selected.value.path, ...targetRuleDefaults(target) }])
  focused.value = key(target.path)
  selected.value = undefined
}
function addTarget(field: Field) {
  editingTargets.value = true
  fields.value.target.push(field)
  filter.value = 'All'
  search.value.target = ''
  if (selected.value) connect(field)
}
function useSchema(side: Side, next: Field[]) {
  fields.value[side] = next
  selected.value = undefined
  refresh.value = undefined
  if (side === 'target') {
    filter.value = 'All'
    search.value.target = ''
    targetRevision.value++
    editingTargets.value = false
    void nextTick(() => {
      const pane = board.value?.querySelector<HTMLElement>('[aria-label="Target fields"]')
      if (!pane) return
      pane.scrollTop = 0
      pane.focus({ preventScroll: true })
      pane.scrollIntoView?.({ block: 'nearest' })
    })
  }
}
function importTargets(next: Field[]) {
  if (fields.value.target.length) review('target', next)
  else useSchema('target', next)
}
function addSource() {
  const value = sourceName.value.trim()
  if (!value) return
  try {
    const path: unknown = value.startsWith('[') ? JSON.parse(value) : [value]
    const field = { path, type: 'unknown' }
    if (!isField(field) || fields.value.source.some(f => key(f.path) === key(field.path))) throw new Error()
    fields.value.source.push(field)
    sourceName.value = ''
  } catch { message.value = 'Enter a unique field name or a JSON array of path segments.' }
}
function review(side: Side, next: Field[]) {
  reset()
  const old = fields.value[side]
  const changes = [
    ...old.filter(f => !next.some(n => key(n.path) === key(f.path))).map(f => `− ${label(f.path)}`),
    ...next.flatMap(f => {
      const previous = old.find(p => key(p.path) === key(f.path))
      if (!previous) return [`+ ${label(f.path)} (${f.type})`]
      return JSON.stringify(previous) === JSON.stringify(f) ? [] : [`${label(f.path)}: ${JSON.stringify(previous)} → ${JSON.stringify(f)}`]
    }),
  ]
  refresh.value = { side, next, changes }
}
function load(side: Side, id: string) {
  const table = context?.value.tables.find(t => t.id === id)
  if (!table) return
  void operation(async signal => {
    const next = await tableFields(table, signal)
    if (!signal.aborted) review(side, next)
  })
}
function sourceExample() {
  try {
    const input: unknown = JSON.parse(pasted.value)
    const values: unknown[] = Array.isArray(input) ? input : [input]
    if (!values.length || values.length > 10 || !discover(values).length) throw new Error()
    rows.value = values
    review('source', discover(values))
  } catch { message.value = 'Paste a JSON object or 1–10 sample records.' }
}
function show(side: Side) {
  return fields.value[side].filter(f => {
    if (!`${label(f.path)} ${f.displayName ?? ''}`.toLowerCase().includes(search.value[side].toLowerCase())) return false
    if (side === 'source') return true
    if (filter.value === 'Required') return f.required
    if (filter.value === 'Unmatched') return !targetRule(f) && !f.generated
    return filter.value === 'All' || matched.value.issues.get(key(f.path)) === filter.value
  })
}
function auto() {
  reset()
  suggestions.value = matched.value.candidates
  if (!suggestions.value.length) message.value = 'No unique matches left. Review ambiguous names or connect fields manually.'
}
function ask() {
  const fieldsJson = JSON.stringify(outgoing.value)
  void operation(async signal => {
    const response = await flowClient.suggestMapping({ flowId: context?.value.flowId, fieldsJson }, { signal, timeoutMs: 80000 })
    if (signal.aborted) return
    suggestions.value = aiCandidates(JSON.parse(response.suggestionsJson), fields.value.source, available.value)
    if (!suggestions.value.length) message.value = 'No suggestions returned.'
  })
}
function run(save: boolean) {
  if (!open.value || props.readonly) return
  if (invalid.value.length) { message.value = 'Repair broken field connections first.'; return }
  if (save && JSON.stringify(draft.value) === original) {
    open.value = false
    return
  }
  if (save && !navigator.onLine) {
    emit('apply', draft.value)
    open.value = false
    return
  }
  void operation(async signal => {
    const response = await flowClient.previewMapping({
      configJson: JSON.stringify(draft.value), rowsJson: JSON.stringify(save ? [] : rows.value), timezone: timezone.value.preference,
    }, { signal })
    if (signal.aborted || !open.value || props.readonly) return
    if (save) {
      emit('apply', draft.value)
      open.value = false
    } else {
      const output: unknown = JSON.parse(response.resultsJson)
      if (Array.isArray(output)) results.value = output
    }
  })
}
function changeSource(rule: Rule, mode: string) {
  const from = rule.from ?? fields.value.source[0]?.path
  const first = from ? `$json${from.map(p => `[${JSON.stringify(p)}]`).join('')}` : '$json'
  const second = selected.value?.path
  if (mode === 'join' && !second) { message.value = 'Select the second source field before joining.'; return }
  const other = second ? `$json${second.map(p => `[${JSON.stringify(p)}]`).join('')}` : "''"
  edit(rule, {
    from: mode === 'field' ? from : undefined,
    literal: mode === 'literal' ? '' : undefined,
    expr: mode === 'join' ? `{{ ${first} + ' ' + ${other} }}` : mode === 'expression' ? `{{ ${first} }}` : undefined,
  })
}
function setJson(rule: Rule, property: 'literal' | 'fallback', text: string) {
  try { edit(rule, { [property]: JSON.parse(text) }) }
  catch { message.value = 'Enter valid JSON, including quotes around strings.' }
}
function active(side: Side, field: Field) {
  if (side === 'target') return key(field.path) === focused.value || (!!selected.value && key(targetRule(field)?.from ?? []) === key(selected.value.path))
  return selected.value === field || rules.value.some(r => key(r.to) === focused.value && r.from && key(r.from) === key(field.path))
}
function valueOf(event: Event) {
  const el = event.currentTarget
  return el instanceof HTMLInputElement || el instanceof HTMLSelectElement || el instanceof HTMLTextAreaElement ? el.value : ''
}
function chooseTable(side: Side, event: Event) {
  load(side, valueOf(event))
  if (event.currentTarget instanceof HTMLSelectElement) event.currentTarget.value = ''
}
</script>

<template>
  <Button
    variant="outline"
    :disabled="readonly"
    @click="start"
  >
    <Maximize2 /> Edit field mapping
  </Button>
  <p
    v-if="!destinations.length && !open"
    class="text-xs text-muted-foreground"
  >
    To load destination columns, connect the Map Fields output to Internal Table (Insert row, Upsert row or Update row) or a database (Insert row or Upsert row).
  </p>
  <p
    v-if="destinations.some(t => t.internal) && !open"
    class="text-xs text-muted-foreground"
  >
    After applying the mapping, open the destination Internal Table and choose Use mapped fields.
  </p>
  <p
    v-if="!open && message"
    role="alert"
  >
    {{ message }}
  </p>
  <p
    v-for="r in Array.isArray(config.rules) ? config.rules.filter(isRule) : []"
    :key="key(r.to)"
    class="text-xs"
  >
    {{ r.from ? label(r.from) : r.expr ?? 'Literal' }} → {{ label(r.to) }}
  </p>
  <NodeEditorDialog
    v-if="!readonly"
    v-model:open="open"
    title="Map Fields"
    description="Drag or select a source, then choose its target. Only mapped fields are emitted."
  >
    <template #toolbar>
      <div class="flex flex-wrap gap-2 max-sm:order-last max-sm:w-full">
        <Button
          :disabled="busy"
          @click="auto"
        >
          Auto-map
        </Button>
        <Button
          v-if="assistant"
          variant="outline"
          :disabled="busy || !available.length"
          @click="consent = !consent"
        >
          Suggest with AI
        </Button>
        <Button
          variant="outline"
          :disabled="!history.length"
          @click="rules = history.pop() ?? rules"
        >
          <Undo2 /> Undo
        </Button>
        <Button
          variant="outline"
          :disabled="busy || !rows.length"
          @click="run(false)"
        >
          Preview {{ rows.length }} rows
        </Button>
        <span
          v-if="busy"
          role="status"
        >Working…</span>
        <span
          v-if="message"
          role="alert"
          class="text-destructive"
        >{{ message }}</span>
      </div>
    </template>
    <details
      v-if="consent || refresh || suggestions.length"
      open
      class="review"
    >
      <summary>Review changes</summary>
      <div v-if="consent">
        Send these field names and types to your tenant’s AI provider?
        <pre>{{ JSON.stringify(outgoing, null, 2) }}</pre>
        <Button @click="ask">
          Send schema
        </Button>
      </div>
      <div
        v-if="refresh"
      >
        Review {{ refresh.side }} changes. Existing rules will be kept.
        <pre>{{ refresh.changes.join('\n') || 'No schema changes' }}</pre>
        <Button @click="useSchema(refresh.side, refresh.next)">
          Use schema
        </Button>
        <Button
          variant="ghost"
          @click="refresh = undefined"
        >
          Discard
        </Button>
      </div>
      <div
        v-if="suggestions.length"
      >
        <label
          v-for="s in suggestions"
          :key="key(s.rule.to)"
          class="block"
        >
          <input
            v-model="s.selected"
            type="checkbox"
          >
          {{ label(s.rule.from ?? []) }} → {{ label(s.rule.to) }} · {{ s.rule.type ?? 'copy' }} · {{ s.reason }}
        </label>
        <Button @click="update([...rules, ...suggestions.filter(s => s.selected).map(s => s.rule)])">
          Apply selected
        </Button>
        <Button
          variant="ghost"
          @click="suggestions = []"
        >
          Discard
        </Button>
      </div>
    </details>
    <div
      ref="board"
      class="relative grid min-h-0 flex-1 auto-rows-max overflow-x-hidden overflow-y-auto lg:grid-cols-[1fr_1.5fr_1fr] lg:grid-rows-[minmax(0,1fr)] lg:gap-x-12 lg:overflow-hidden"
    >
      <svg
        class="pointer-events-none absolute inset-0 hidden size-full text-primary lg:block"
        aria-hidden="true"
      >
        <path
          v-for="line in lines"
          :key="line.d"
          :d="line.d"
          fill="none"
          stroke="currentColor"
          :stroke-width="line.highlighted ? 2 : 1"
          :opacity="line.highlighted ? 1 : 0.4"
        />
      </svg>
      <section
        v-for="side in sides"
        :key="side"
        :aria-label="side === 'target' ? 'Target fields' : 'Source fields'"
        :tabindex="side === 'target' ? -1 : undefined"
        :class="{ 'lg:order-3': side === 'target' }"
      >
        <div class="flex items-center justify-between gap-2">
          <h3>{{ side === 'source' ? 'Source' : 'Target' }} · {{ fields[side].length }}</h3>
          <button
            v-if="side === 'target' && fields.target.length"
            class="text-xs font-medium text-primary hover:underline"
            :aria-expanded="showTargetSetup"
            @click="editingTargets = !editingTargets"
          >
            {{ editingTargets ? 'Hide setup' : 'Add or load fields' }}
          </button>
        </div>
        <details
          v-if="side === 'target' && showTargetSetup && !destinations.length"
          :open="!fields.target.length || !!missingSetup || !!missingInternal"
          class="rounded-md bg-muted/60 p-2 text-xs leading-relaxed"
        >
          <summary class="font-medium text-foreground">
            How to load table columns
          </summary>
          <div class="my-1.5 flex items-center gap-1.5 font-medium">
            <Cable class="size-4 text-primary" /> Map Fields
            <ArrowRight class="size-3 text-muted-foreground" />
            <Database class="size-4 text-primary" /> Table
          </div>
          <p v-if="missingSetup">
            Set <strong>{{ missingSetup }}</strong> to <strong>Insert row</strong> or <strong>Upsert row</strong> and choose a table. Reopen this editor to load its columns.
          </p>
          <p v-if="missingInternal">
            Set <strong>{{ missingInternal }}</strong> to <strong>Insert row</strong>, <strong>Upsert row</strong> or <strong>Update row</strong> and choose an internal table.
          </p>
          <p v-if="!missingInternal && !missingSetup">
            Connect the Map Fields output to <strong>Internal Table</strong> and select Insert row, Upsert row or Update row.
          </p>
          <p v-if="!missingInternal && !missingSetup">
            To load columns, connect the <strong>Map Fields output</strong> to a PostgreSQL, MySQL, MariaDB, Oracle Database or Microsoft SQL Server node on the canvas. Choose <strong>Insert row</strong> or <strong>Upsert row</strong>, select a table, then reopen this editor.
          </p>
        </details>
        <p
          v-else-if="side === 'target' && showTargetSetup"
          class="text-xs text-muted-foreground"
        >
          Load columns from a connected table or define your own fields below.
        </p>
        <select
          v-if="(side === 'source' || showTargetSetup) && context?.tables.some(t => t.direction === side)"
          :aria-label="`${side} table`"
          @change="chooseTable(side, $event)"
        >
          <option value="">
            {{ side === 'target' ? 'Load target columns from a table…' : 'Refresh from table…' }}
          </option>
          <option
            v-for="t in context.tables.filter(t => t.direction === side)"
            :key="t.id"
            :value="t.id"
          >
            {{ t.name }} · {{ t.internal ? 'Internal Table' : t.config.relation }}
          </option>
        </select>
        <TargetFields
          v-if="side === 'target'"
          v-show="showTargetSetup && refresh?.side !== 'target'"
          :key="targetRevision"
          :fields="fields.target"
          :selected="selected"
          @add="addTarget"
          @review="importTargets"
        />
        <details
          v-else
          :open="fields.source.length === 0"
        >
          <summary>Define fields or paste JSON</summary>
          <div class="flex gap-1">
            <input
              v-model="sourceName"
              :aria-label="`New ${side} field`"
              placeholder="Field name or [&quot;a&quot;,&quot;b&quot;]"
              @keydown.enter.prevent="addSource"
            >
            <Button
              size="sm"
              @click="addSource"
            >
              Add
            </Button>
          </div>
          <textarea
            v-model="pasted"
            placeholder="Temporary sample records"
          />
          <Button
            size="sm"
            @click="sourceExample"
          >
            Read JSON
          </Button>
          <Button
            v-if="samples.length"
            size="sm"
            variant="outline"
            @click="rows = samples; review(side, discover(samples))"
          >
            Use input page
          </Button>
        </details>
        <p
          v-if="side === 'target' && fields.target.length && showTargetSetup"
          class="border-t pt-2 text-xs text-muted-foreground"
        >
          {{ selected ? `Choose a field for ${label(selected.path)}.` : 'Select a source, then a target below, or use Auto-map.' }}
        </p>
        <div
          data-controls
          class="sticky top-0 z-10 grid gap-2 bg-background py-1"
        >
          <input
            v-if="side === 'source' || fields.target.length"
            v-model="search[side]"
            type="search"
            :aria-label="`Search ${side}`"
            placeholder="Search fields"
          >
          <select
            v-if="side === 'target' && fields.target.length"
            v-model="filter"
            aria-label="Filter target fields"
          >
            <option
              v-for="item in ['All','Required','Unmatched','Ambiguous','Check types']"
              :key="item"
            >
              {{ item }}
            </option>
          </select>
        </div>
        <div
          v-for="field in show(side)"
          :key="key(field.path)"
          :data-end="side + key(field.path)"
          class="flex items-center gap-1"
        >
          <button
            class="endpoint"
            :class="{ active: active(side, field) }"
            :draggable="side === 'source'"
            :disabled="side === 'target' && field.generated"
            @dragstart="selected = field; $event.dataTransfer?.setData('text/plain', label(field.path))"
            @dragover.prevent
            @drop.prevent="side === 'target' && connect(field)"
            @click="side === 'source' ? selected = field : connect(field)"
            @focus="side === 'target' && (focused = key(field.path))"
          >
            <span>{{ field.displayName || label(field.path) }}{{ field.required ? ' *' : '' }}</span>
            <small v-if="field.displayName">{{ label(field.path) }}</small>
            <small>{{ field.conversion === 'copy' ? 'Source type' : field.type }} {{ field.generated ? (side === 'target' ? 'Read-only · generated by database' : 'Generated') : field.hasDefault ? 'DB default' : '' }}
              {{ side === 'target' ? (targetRule(field) ? '✓' : matched.issues.get(key(field.path))) : '' }}</small>
          </button>
          <button
            v-if="side === 'target' && !targetRule(field) && !field.generated"
            :aria-label="`Literal for ${label(field.path)}`"
            @click="update([...rules, { ...targetRuleDefaults(field), literal: '' }])"
          >
            + value
          </button>
          <button
            :aria-label="`Remove ${side} ${label(field.path)}`"
            :disabled="refresh?.side === side"
            @click="fields[side] = fields[side].filter(f => f !== field); selected = undefined"
          >
            <Trash2 class="size-3" />
          </button>
        </div>
      </section>
      <section
        aria-label="Mapping rules"
        class="bg-muted/40 lg:order-2 lg:border-x"
      >
        <h3
          data-controls
          class="sticky top-0 z-10 bg-background py-1"
        >
          Rules · {{ rules.length }}/128
        </h3>
        <p v-if="!rules.length">
          Connect fields or use Auto-map to review matching names.
        </p>
        <article
          v-for="rule in rules"
          :key="key(rule.to)"
          :data-end="'rule' + key(rule.to)"
          class="grid gap-2 border-b py-2"
          :class="{ active: focused === key(rule.to) }"
          @focusin="focused = key(rule.to)"
        >
          <div class="flex items-center gap-2 font-medium">
            <span>{{ rule.from ? label(rule.from) : rule.expr ? 'Expression' : 'Literal' }}</span>
            <ArrowRight class="size-4 grow text-primary" />
            {{ label(rule.to) }}
            <button
              :aria-label="`Disconnect ${label(rule.to)}`"
              @click="update(rules.filter(r => r !== rule))"
            >
              <Trash2 class="size-4" />
            </button>
          </div>
          <p
            v-if="invalid.includes(rule)"
            class="text-destructive"
          >
            Broken connection
          </p>
          <div class="flex flex-wrap gap-1">
            <select
              aria-label="Source kind"
              :value="rule.from ? 'field' : rule.expr ? 'expression' : 'literal'"
              @change="changeSource(rule, valueOf($event))"
            >
              <option value="field">
                Field
              </option><option value="literal">
                Literal
              </option><option value="expression">
                Expression
              </option><option value="join">
                Join with selected field
              </option>
            </select>
          </div>
          <textarea
            v-if="rule.expr !== undefined"
            aria-label="Expression"
            :value="rule.expr"
            @change="edit(rule, {expr: valueOf($event)})"
          />
          <input
            v-else-if="!rule.from"
            aria-label="Literal JSON"
            :value="JSON.stringify(rule.literal)"
            @change="setJson(rule, 'literal', valueOf($event))"
          >
          <details>
            <summary>Missing and null values</summary>
            <label>Missing <select
              :value="rule.missing ?? 'error'"
              @change="edit(rule, {missing: valueOf($event)})"
            ><option>error</option><option>omit</option><option>null</option><option>fallback</option></select></label>
            <label>Null <select
              :value="rule.null ?? 'keep'"
              @change="edit(rule, {null: valueOf($event)})"
            ><option>keep</option><option>error</option><option>fallback</option></select></label>
            <input
              v-if="rule.missing === 'fallback' || rule.null === 'fallback'"
              aria-label="Fallback JSON"
              placeholder="Fallback as JSON"
              :value="JSON.stringify(rule.fallback)"
              @change="setJson(rule, 'fallback', valueOf($event))"
            >
          </details>
          <div
            v-if="draft.version === 2"
            class="grid min-w-0 gap-2 rounded-md border bg-muted/30 p-2"
          >
            <div class="flex flex-wrap items-center justify-between gap-1">
              <strong>Transform · {{ rule.transforms?.length ?? 0 }}/8</strong>
              <select
                aria-label="Add transform"
                :disabled="rule.transforms?.length === 8"
                @change="addStep(rule,$event)"
              >
                <option
                  value=""
                  disabled
                  selected
                >
                  Add step…
                </option>
                <option
                  v-for="[title, expression] in snippets"
                  :key="title"
                  :value="expression"
                >
                  {{ title }}
                </option>
              </select>
            </div>
            <small v-if="rule.transforms?.length">$value is the previous result. $json is the original row.</small>
            <div
              v-for="(step, index) in rule.transforms"
              :key="index"
              class="grid min-w-0 gap-1"
            >
              <div class="flex items-center gap-2 text-xs">
                <span class="mr-auto">Step {{ index + 1 }}</span>
                <button
                  :disabled="index === 0"
                  :aria-label="`Move step ${index + 1} up`"
                  @click="changeStep(rule,index,'up')"
                >
                  ↑ Up
                </button>
                <button
                  :disabled="index + 1 === rule.transforms?.length"
                  :aria-label="`Move step ${index + 1} down`"
                  @click="changeStep(rule,index,'down')"
                >
                  ↓ Down
                </button>
                <button
                  :aria-label="`Remove step ${index + 1}`"
                  @click="changeStep(rule,index,'remove')"
                >
                  Remove
                </button>
              </div>
              <ExpressionEditor
                compact
                transform
                :label="`${label(rule.to)} transform ${index + 1}`"
                :model-value="step"
                @update:model-value="changeStep(rule,index,'edit',$event)"
              />
              <p
                v-if="stepError(rule,index)"
                role="alert"
                class="text-xs text-destructive"
              >
                Check step {{ index + 1 }} and its input type.
              </p>
            </div>
          </div>
          <label>Conversion
            <select
              aria-label="Conversion"
              :value="rule.type ?? 'copy'"
              @change="edit(rule, {type: valueOf($event)})"
            >
              <option
                v-for="cast in casts"
                :key="cast"
              >{{ cast }}</option>
            </select>
          </label>
        </article>
      </section>
    </div>
    <details
      v-if="results.length"
      open
      class="review"
    >
      <summary>Preview results</summary>
      <p class="text-xs text-muted-foreground">
        {{ timezone.source }}: {{ timezone.effective }}
      </p>
      <div
        v-for="(result, i) in results"
        :key="i"
        class="grid gap-2 sm:grid-cols-2"
      >
        <pre>{{ i + 1 }} · {{ JSON.stringify(rows[i], null, 2) }}</pre>
        <pre>{{ JSON.stringify(result, null, 2) }}</pre>
      </div>
    </details>
    <template #actions>
      <Button
        variant="outline"
        @click="open = false"
      >
        Cancel
      </Button>
      <Button
        :disabled="busy || !rules.length || !!refresh"
        @click="run(true)"
      >
        Apply mapping
      </Button>
    </template>
  </NodeEditorDialog>
</template>

<style scoped>
@reference "../../style.css";
section { @apply flex min-h-0 min-w-0 flex-col gap-2 overflow-auto px-3 pb-3 text-sm max-lg:max-h-[65dvh]; }
section > * { flex-shrink: 0; }
section > details, section > form { max-height: 32dvh; overflow: auto; }
h3 { @apply font-semibold; }
summary { @apply cursor-pointer text-xs text-muted-foreground; }
select, textarea, input:not([type=checkbox]) { @apply min-w-0 rounded border bg-background p-1.5 text-sm; }
textarea { @apply w-full font-mono; }
.endpoint { @apply flex min-w-0 grow flex-col items-start rounded border-l-2 px-2 py-1 text-left break-all hover:bg-muted; }
small { @apply text-muted-foreground; }
.active { @apply border-primary bg-primary/10; }
.review { @apply max-h-[22dvh] shrink-0 overflow-auto border-y p-2 text-sm; }
pre { @apply whitespace-pre-wrap break-all p-1 text-xs; }
</style>
