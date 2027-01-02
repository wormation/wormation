<script setup lang="ts">
import { computed, inject, nextTick, ref, useId } from 'vue'
import { Plus, Trash2 } from '@lucide/vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Textarea } from '@/components/ui/textarea'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { DATA_FIELD, allowMapping, dataFields, expressionInputPage, mappingTarget } from '../dataMapping'
import { listError, literalPattern, literalText, MAX_RULES, pathError, readRules, ruleErrors, type ScreenRule } from './screenText'

const props = defineProps<{ readonly?: boolean; failure?: string }>()
const model = defineModel<unknown>()
const uid = useId()
const input = inject(expressionInputPage, undefined)
const target = inject(mappingTarget, undefined)
const paths = computed(() => {
  const choices = new Map<string, string>()
  for (const field of dataFields(input?.value?.items ?? [])) {
    if (field.stringPath && !pathError(field.stringPath)) choices.set(`{{ ${field.path} }}`, field.stringPath)
  }
  return choices
})
const actions = [
  { value: 'redact', label: 'Redact matches' },
  { value: 'block', label: 'Block if matched' },
  { value: 'maxLength', label: 'Block if longer than' },
]
const modes = [{ value: 'plain', label: 'Plain text' }, { value: 'regex', label: 'Regular expression' }]
const parsed = computed(() => readRules(model.value))
const rules = computed(() => parsed.value.rules)
const problem = computed(() => parsed.value.error ?? listError(model.value, rules.value.length))
const advanced = ref(false)
const json = computed(() => typeof model.value === 'string' ? model.value
  : JSON.stringify(model.value === undefined ? [] : model.value, null, 2))
// A regex being typed can temporarily look like a literal. Keep that choice
// while the stored pattern matches; infer it again after external edits.
const regex = ref<(string | undefined)[]>([])
const rows = computed(() => rules.value.map((rule, i) => {
  const error = ruleErrors(rule, rules.value, i, props.failure)
  const pattern = rule.action === 'maxLength' ? '' : rule.pattern
  const plain = regex.value[i] === pattern ? undefined : literalText(pattern)
  const text = plain ?? pattern
  const verb = rule.action === 'redact' ? 'Redact' : 'Block'
  const summary = rule.action === 'maxLength' ? `Block if ${rule.field} exceeds ${rule.maxChars} characters.`
    : `${verb} if ${rule.field} ${plain === undefined ? 'matches' : 'contains'} “${text}”.`
  return { rule, error, text, summary, plain: plain !== undefined, key: `${uid}-${i}` }
}))

function update(index: number, rule: ScreenRule) {
  if (!props.readonly) model.value = rules.value.map((old, i) => i === index ? rule : old)
}
function focusRow(index: number) {
  void nextTick(() => (document.getElementById(`${uid}-${index}-field`) ?? document.getElementById(`${uid}-add`))?.focus())
}
function add(example = false) {
  const count = rules.value.length
  if (props.readonly || count >= MAX_RULES) return
  let number = 1
  while (rules.value.some(rule => rule.id === `rule-${number}`)) number++
  model.value = [...rules.value, example
    ? { id: 'ticket', field: 'text', action: 'redact', pattern: 'case-[0-9]+' }
    : { id: `rule-${number}`, field: '', action: 'redact', pattern: '' }]
  focusRow(count)
}
function remove(index: number) {
  target?.(() => false)
  regex.value.splice(index, 1)
  model.value = rules.value.filter((_, i) => i !== index)
  focusRow(Math.min(index, rules.value.length - 2))
}
function action(index: number, value?: string) {
  const row = rules.value[index]
  if (!row || row.action === value) return
  const { id, field } = row
  if (value === 'maxLength') {
    regex.value[index] = undefined
    update(index, { id, field, action: value, maxChars: null })
  } else if (value === 'block' || value === 'redact') {
    update(index, { id, field, action: value, pattern: row.action === 'maxLength' ? '' : row.pattern })
  }
}
function match(index: number, text: string, plain: boolean) {
  const row = rules.value[index]
  if (!row || row.action === 'maxLength') return
  const pattern = plain ? literalPattern(text) : text
  regex.value[index] = plain ? undefined : pattern
  if (row.pattern !== pattern) update(index, { ...row, pattern })
}
function insert(index: number, expression: string) {
  const field = paths.value.get(expression)
  const row = rules.value[index]
  if (!row || props.readonly || !field || advanced.value || !document.getElementById(`${uid}-${index}-field`)) return false
  update(index, { ...row, field })
  focusRow(index)
  return true
}
function drop(index: number, event: DragEvent) {
  if (!event.dataTransfer?.types.includes(DATA_FIELD)) return
  event.preventDefault()
  insert(index, event.dataTransfer.getData(DATA_FIELD))
}
function editJson(value: string | number) {
  advanced.value = true
  regex.value = []
  model.value = String(value)
}
</script>

<template>
  <section
    class="grid min-w-0 gap-3 text-sm"
    aria-label="Screening rules"
  >
    <header class="flex flex-wrap items-baseline justify-between gap-1">
      <strong>Screening rules</strong>
      <span
        v-if="!parsed.error"
        class="text-xs tabular-nums text-muted-foreground"
      >{{ rules.length }} / {{ MAX_RULES }}</span>
    </header>
    <p class="text-xs leading-relaxed text-muted-foreground">
      Type a text field path or focus Input field and pick a string from Input.
      Each rule checks the original text on every item.
      <strong>Blocked</strong> wins even when a redaction matches first.
    </p>
    <template v-if="advanced || parsed.error">
      <label :for="`${uid}-json`">Screening rules (JSON)</label>
      <Textarea
        :id="`${uid}-json`"
        :model-value="json"
        :readonly="readonly"
        rows="9"
        spellcheck="false"
        class="max-h-96 font-mono text-xs"
        @update:model-value="editJson"
      />
      <p
        v-if="failure"
        role="alert"
        class="text-destructive"
      >
        {{ failure }}
      </p>
    </template>
    <template v-else>
      <div
        v-if="!rows.length && !readonly"
        class="grid justify-items-start gap-2 border-l-2 border-primary bg-muted/40 p-3"
      >
        <strong>Hide ticket numbers in <code>text</code></strong>
        <span class="font-mono text-xs">case-123 → [REDACTED]</span>
        <Button
          type="button"
          size="sm"
          variant="outline"
          @click="add(true)"
        >
          Use example
        </Button>
      </div>
      <datalist :id="`${uid}-paths`">
        <option
          v-for="path in paths.values()"
          :key="path"
          :value="path"
        />
      </datalist>
      <fieldset
        v-for="({ rule, error, text, summary, plain, key }, i) in rows"
        :key="key"
        :disabled="readonly"
        :aria-label="`Rule ${i + 1}`"
        class="grid min-w-0 gap-3 border-t pt-3"
      >
        <div class="flex items-center justify-between gap-2">
          <strong class="line-clamp-2 text-sm wrap-anywhere">{{ error.field || error.match ? `Rule ${i + 1}` : summary }}</strong>
          <Button
            v-if="!readonly"
            variant="ghost"
            size="icon-sm"
            type="button"
            :aria-label="`Remove rule ${i + 1}`"
            @click="remove(i)"
          >
            <Trash2 />
          </Button>
        </div>
        <div class="pair">
          <div>
            <label :for="`${key}-field`">Input field</label>
            <Input
              :id="`${key}-field`"
              :model-value="rule.field"
              :list="`${uid}-paths`"
              placeholder="text"
              :aria-invalid="!!error.field"
              :aria-describedby="`${key}-field-help`"
              @focus="target?.(expression => insert(i, expression))"
              @dragover="allowMapping($event, !readonly)"
              @drop="drop(i, $event)"
              @update:model-value="update(i, { ...rule, field: String($event) })"
            />
            <small
              :id="`${key}-field-help`"
              :class="{ 'text-destructive': error.field }"
            >{{ error.field || 'For nested text, use messages.0.content.' }}</small>
          </div>
          <div>
            <label :for="`${key}-action`">Action</label>
            <SimpleSelect
              :id="`${key}-action`"
              :options="actions"
              :disabled="readonly"
              :model-value="rule.action"
              @update:model-value="action(i, $event)"
            />
          </div>
        </div>
        <div v-if="rule.action === 'maxLength'">
          <label :for="`${key}-match`">Maximum characters</label>
          <Input
            :id="`${key}-match`"
            type="number"
            min="1"
            max="16384"
            step="1"
            :model-value="rule.maxChars ?? ''"
            :aria-invalid="!!error.match"
            :aria-describedby="`${key}-hint`"
            @update:model-value="update(i, { ...rule, maxChars: $event === '' ? null : Number($event) })"
          />
          <small
            :id="`${key}-hint`"
            :class="{ 'text-destructive': error.match }"
          >{{ error.match || 'Counts Unicode characters. Each field must also fit in 16 KiB.' }}</small>
        </div>
        <div
          v-else
          class="pair"
        >
          <div>
            <label :for="`${key}-mode`">Match type</label>
            <SimpleSelect
              :id="`${key}-mode`"
              :options="modes"
              :disabled="readonly"
              :model-value="plain ? 'plain' : 'regex'"
              @update:model-value="match(i, text, $event === 'plain')"
            />
          </div>
          <div>
            <label :for="`${key}-match`">{{ plain ? 'Text to match' : 'Pattern' }}</label>
            <Textarea
              :id="`${key}-match`"
              :model-value="text"
              :aria-invalid="!!error.match"
              :aria-describedby="`${key}-hint`"
              :placeholder="plain ? 'Internal only' : 'case-[0-9]+'"
              rows="1"
              spellcheck="false"
              class="min-h-9 font-mono"
              @update:model-value="match(i, String($event), plain)"
            />
            <small
              :id="`${key}-hint`"
              :class="{ 'text-destructive': error.match }"
            >{{ error.match || (plain ? 'Matches anywhere, with the same capitalization.' : 'Rust regex without / delimiters, e.g. case-[0-9]+.') }}</small>
          </div>
        </div>
        <div>
          <label :for="`${key}-id`">Rule ID</label>
          <Input
            :id="`${key}-id`"
            :model-value="rule.id"
            :aria-invalid="!!error.id"
            :aria-describedby="`${key}-id-help`"
            @update:model-value="update(i, { ...rule, id: String($event) })"
          />
          <small
            :id="`${key}-id-help`"
            :class="{ 'text-destructive': error.id }"
          >{{ error.id || 'Identifies this match in ruleIds.' }}</small>
        </div>
        <p
          v-if="error.server"
          role="alert"
          class="text-destructive"
        >
          {{ error.server }}
        </p>
      </fieldset>
      <Button
        v-if="!readonly"
        :id="`${uid}-add`"
        variant="outline"
        type="button"
        :disabled="rows.length >= MAX_RULES"
        @click="add()"
      >
        <Plus /> Add rule
      </Button>
      <small v-if="rows.length === MAX_RULES">All 16 rules are in use. Remove one to add another.</small>
    </template>
    <p
      v-if="problem"
      role="status"
      class="text-xs text-destructive"
    >
      {{ problem }}
    </p>
    <button
      v-if="!readonly"
      type="button"
      class="justify-self-start text-xs underline"
      :disabled="!!parsed.error"
      @click="advanced = !advanced"
    >
      {{ advanced || parsed.error ? 'Back to rules' : 'Advanced → JSON' }}
    </button>
    <details class="text-xs leading-relaxed text-muted-foreground">
      <summary class="cursor-pointer font-medium text-foreground">
        How to test and route items
      </summary>
      <p>Missing or non-text fields cause errors. If input is unavailable, Load input can run upstream steps. Test this node checks the current rules without calling the next step.</p>
      <p>Try the ticket example and add a rule to block “Internal only” in <code>text</code>. Inspect Output:</p>
      <ul class="mt-1 list-disc space-y-1 pl-4">
        <li><strong>Pass:</strong> “Hello” stays unchanged.</li>
        <li><strong>Redacted:</strong> “case-123” becomes <code>[REDACTED]</code>.</li>
        <li><strong>Blocked:</strong> “Internal only case-123” returns only the blocking rule ID.</li>
      </ul>
      <p>Use <code v-pre>{{ $json.item.text }}</code> from Pass or Redacted. Earlier steps and run history may still hold the original.</p>
    </details>
  </section>
</template>

<style scoped>
.pair {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 14rem), 1fr));
  gap: 0.75rem;
  align-items: start;
}
label, small {
  display: block;
  font-size: 0.75rem;
}
label { margin-bottom: 0.25rem; font-weight: 500; }
small, details p { margin-top: 0.25rem; overflow-wrap: anywhere; }
small:not(.text-destructive) { color: var(--muted-foreground); }
</style>
