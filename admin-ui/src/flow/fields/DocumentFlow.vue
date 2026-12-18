<script setup lang="ts">
import { computed, inject, onBeforeUnmount, ref, watch } from 'vue'
import { ArrowRight, Copy, Play } from '@lucide/vue'
import { errorMessage, flowClient } from '@/api/client'
import JsonView from '@/components/JsonView.vue'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import type { PreviewDocumentResponse } from '@/gen/wormation/v1/flow_pb'
import { dataFields, expressionInputPage } from '../dataMapping'
import { editorEnvironment } from '../environment'
import { useEditorTimezone } from '../timezone'
import type { Config } from '../schema'
import ExpressionModeField from './ExpressionModeField.vue'

const props = defineProps<{ config: Config; nodeId: string; runId?: string }>()
const emit = defineEmits<{ apply: [Config]; close: [] }>()
const formats = ['json', 'yaml', 'xml', 'html', 'css']
const setting = (key: string, fallback: string) => typeof props.config[key] === 'string' ? props.config[key] : fallback
const format = ref(setting('format', 'json'))
const text = ref<unknown>(setting('text', ''))
const outputFormat = ref(setting('outputFormat', 'values'))
const targetFormat = ref(setting('targetFormat', 'value'))
const targetXmlShape = ref(setting('targetXmlShape', targetFormat.value === 'xml' ? 'values' : ''))
watch(targetFormat, target => {
  if (target === 'xml' && !targetXmlShape.value) targetXmlShape.value = format.value === 'xml' ? outputFormat.value : 'values'
})
const settings = computed(() => ({
  format: format.value, targetFormat: targetFormat.value, outputFormat: outputFormat.value,
  targetXmlShape: targetXmlShape.value || undefined,
}))
const environment = inject(editorEnvironment, ref(''))
const timezone = useEditorTimezone()
const input = inject(expressionInputPage)
const sample = computed(() => {
  const page = input?.value
  return page?.nodeId === props.nodeId && page.runId === props.runId ? page : undefined
})
const selected = ref(0)
const pasted = ref('')
const pane = ref('Source')
const resolved = ref('')
const pending = ref(false)
const error = ref('')
const result = ref<PreviewDocumentResponse>()
const raw = ref(false)
const envelope = ref(false)
const query = ref('')
const collapsed = ref(new Set<string>())
const paths = computed(() => {
  const data = result.value
  if (!data || data.dataTruncated) return []
  return dataFields([JSON.parse(data.dataJson)], true)
})
const visible = computed(() => paths.value.filter(field => query.value
  ? field.path.toLowerCase().includes(query.value.toLowerCase())
  : ![...collapsed.value].some(path => field.path.startsWith(path + '.') || field.path.startsWith(path + '['))))
const output = computed(() => {
  const data = result.value
  if (!data || data.error) return ''
  if (!data.outputJson) return data.dataJson
  if (envelope.value || data.outputTruncated) return data.outputJson
  const item: unknown = JSON.parse(data.outputJson)
  return item && typeof item === 'object' && 'text' in item && typeof item.text === 'string' ? item.text : ''
})
const truncated = computed(() => result.value?.outputJson ? result.value.outputTruncated : result.value?.dataTruncated)
let request: AbortController | undefined
function invalidate() {
  request?.abort()
  pending.value = false
  resolved.value = error.value = ''
  result.value = undefined
  collapsed.value.clear()
}
watch(sample, () => { selected.value = 0 })
watch([settings, text, sample, selected, pasted, environment, timezone], invalidate, { flush: 'sync' })
onBeforeUnmount(invalidate)

async function preview() {
  invalidate()
  request = new AbortController()
  const { signal } = request
  pending.value = true
  try {
    let source = selected.value < 0 ? pasted.value : text.value
    if (selected.value >= 0 && typeof source === 'string' && source.includes('{{')) {
      const page = sample.value
      const response = await flowClient.previewExpression({
        timezone: timezone.value.preference,
        nodeId: props.nodeId, runId: props.runId, expression: source, environment: environment.value,
        sample: page && { sourceNodeId: page.sourceNodeId, sourcePort: page.sourcePort, offset: page.offset + selected.value },
      }, { signal })
      if (signal.aborted) return
      source = JSON.parse(response.resultJson)
    }
    if (typeof source !== 'string') throw new Error('Text must resolve to a string. Select an input item or paste a sample.')
    const bytes = new TextEncoder().encode(source)
    if (bytes.length > 1024 * 1024) throw new Error('Text exceeds 1 MiB.')
    resolved.value = bytes.length > 65536 ? new TextDecoder().decode(bytes.subarray(0, 65536), { stream: true }) + '… (truncated)' : source
    const response = await flowClient.previewDocument({ ...settings.value, text: source }, { signal })
    if (!signal.aborted) {
      result.value = response
      pane.value = 'Data'
    }
  } catch (e) {
    if (!signal.aborted) error.value = errorMessage(e)
  } finally {
    if (!signal.aborted) pending.value = false
  }
}
async function copy(value: string) {
  try { await navigator.clipboard.writeText(value) } catch { error.value = 'Clipboard unavailable. Select and copy the text instead.' }
}
</script>

<template>
  <Dialog
    :open="true"
    @update:open="!$event && emit('close')"
  >
    <DialogContent class="max-h-[94dvh] overflow-auto sm:max-w-[94vw]">
      <DialogHeader>
        <DialogTitle>Format Parser</DialogTitle>
        <DialogDescription>Preview one document without running the flow. Pasted samples stay in this dialog.</DialogDescription>
      </DialogHeader>
      <div class="flex flex-wrap items-center gap-2">
        <select
          v-model="selected"
          aria-label="Preview source"
        >
          <template v-if="sample?.items.length">
            <option
              v-for="(_, i) in sample.items"
              :key="i"
              :value="i"
            >
              {{ sample.label }} · Item {{ sample.offset + i + 1 }}
            </option>
          </template>
          <option
            v-else
            :value="0"
          >
            Configured text
          </option>
          <option :value="-1">
            Paste a sample
          </option>
        </select>
        <Button
          :disabled="pending"
          @click="preview"
        >
          <Play />{{ pending ? 'Previewing…' : 'Preview' }}
        </Button>
        <span
          v-if="selected >= 0 && typeof text === 'string' && text.includes('{{')"
          class="text-xs text-muted-foreground"
        >{{ timezone.source }}: {{ timezone.effective }}</span>
        <span
          v-if="error"
          role="alert"
          class="text-sm text-destructive"
        >{{ error }}</span>
      </div>
      <nav
        class="flex gap-2 lg:hidden"
        aria-label="Preview panes"
      >
        <Button
          v-for="label in ['Source','Data','Output']"
          :key="label"
          :variant="pane === label ? 'default' : 'outline'"
          @click="pane = label"
        >
          {{ label }}
        </Button>
      </nav>
      <div class="grid divide-x rounded-md border lg:grid-cols-3">
        <section :class="{ inactive: pane !== 'Source' }">
          <h3>Source <ArrowRight /></h3>
          <select
            v-model="format"
            aria-label="Source format"
          >
            <option
              v-for="f in formats"
              :key="f"
              :value="f"
            >
              {{ f.toUpperCase() }}
            </option>
          </select>
          <textarea
            v-if="selected < 0"
            v-model="pasted"
            rows="10"
            aria-label="Temporary document"
            placeholder="Paste a document to preview"
            class="rounded-md border p-2 font-mono"
          />
          <ExpressionModeField
            v-else
            v-slot="{ value, update }"
            v-model="text"
            input-id="document-text"
            label="Text"
            :node-id="nodeId"
            :run-id="runId"
          >
            <Textarea
              id="document-text"
              aria-label="Text"
              class="min-h-36 font-mono"
              :model-value="typeof value === 'string' ? value : ''"
              @update:model-value="update"
            />
          </ExpressionModeField>
          <pre v-if="resolved && selected >= 0">{{ resolved }}</pre>
        </section>
        <section :class="{ inactive: pane !== 'Data' }">
          <h3>Data <ArrowRight /></h3>
          <template v-if="format === 'xml'">
            <select
              v-model="outputFormat"
              aria-label="XML parser shape"
            >
              <option value="values">
                Values
              </option><option value="tree">
                DOM tree
              </option>
            </select>
            <p>Values flattens attributes. Use DOM tree for attribute identity and mixed content order.</p>
          </template>
          <template v-if="result">
            <label><input
              v-model="raw"
              type="checkbox"
            > Raw JSON</label>
            <p v-if="result.dataTruncated">
              Truncated to 64 KiB
            </p>
            <JsonView
              v-if="raw || !paths.length"
              :text="result.dataJson"
            />
            <template v-else>
              <input
                v-model="query"
                type="search"
                aria-label="Search paths"
                placeholder="Search paths"
                class="rounded-md border p-2"
              >
              <div class="overflow-auto">
                <div
                  v-for="field in visible"
                  :key="field.path"
                  class="flex items-center gap-1 py-1 font-mono text-xs"
                  :style="{ paddingLeft: `${field.depth}rem` }"
                >
                  <button
                    v-if="['array','object'].includes(field.type)"
                    :aria-expanded="!collapsed.has(field.path)"
                    :aria-label="`Toggle ${field.path}`"
                    @click="collapsed.has(field.path) ? collapsed.delete(field.path) : collapsed.add(field.path)"
                  >
                    {{ collapsed.has(field.path) ? '▸' : '▾' }}
                  </button>
                  <button
                    class="flex items-center gap-1 text-primary"
                    :title="`Copy ${field.path}`"
                    @click="copy(field.path)"
                  >
                    {{ field.label }}<Copy class="size-3" />
                  </button>
                  <span class="text-muted-foreground">{{ field.type }}</span>{{ field.preview }}
                </div>
              </div>
              <p>Tree shows a sample of paths. Use Raw JSON for the full value.</p>
            </template>
          </template>
        </section>
        <section :class="{ inactive: pane !== 'Output' }">
          <h3>Output</h3>
          <select
            v-model="targetFormat"
            aria-label="Output format"
          >
            <option value="value">
              Structured value
            </option>
            <option
              v-for="f in formats"
              :key="f"
              :value="f"
            >
              {{ f.toUpperCase() }} text
            </option>
          </select>
          <select
            v-if="targetFormat === 'xml'"
            v-model="targetXmlShape"
            aria-label="XML writer shape"
          >
            <option value="values">
              Values
            </option><option value="tree">
              DOM tree
            </option>
          </select>
          <p
            v-if="result?.error"
            role="alert"
            class="text-destructive"
          >
            {{ result.error }}. Check the target shape or use Format Parser → Map Fields → Write Document.
          </p>
          <template v-else-if="result">
            <label v-if="result.outputJson"><input
              v-model="envelope"
              type="checkbox"
            > Show next item</label>
            <p v-if="truncated">
              Next item truncated to 64 KiB
            </p>
            <JsonView
              v-if="!result.outputJson || envelope || result.outputTruncated || targetFormat === 'json'"
              :text="output"
            />
            <pre v-else>{{ output }}</pre>
            <Button
              v-if="!truncated"
              variant="outline"
              @click="copy(output)"
            >
              <Copy /> Copy {{ envelope || !result.outputJson ? 'item' : 'document' }}
            </Button>
          </template>
        </section>
      </div>
      <DialogFooter>
        <Button
          variant="outline"
          @click="emit('close')"
        >
          Cancel
        </Button>
        <Button @click="emit('apply', { ...settings, text }); emit('close')">
          Apply settings
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>

<style scoped>
@reference "../../style.css";
section { @apply flex h-[52dvh] min-w-0 flex-col gap-3 overflow-auto p-4 text-sm; }
h3 { @apply flex items-center justify-between font-semibold; }
h3 svg { @apply size-4 text-muted-foreground; }
select { @apply max-w-full rounded-md border bg-background p-2 text-sm; }
pre { @apply whitespace-pre-wrap break-all rounded bg-muted p-3 text-xs; }
p { @apply text-xs; }
@media (width < 64rem) { .inactive { display: none; } }
</style>
