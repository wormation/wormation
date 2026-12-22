<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { credentialClient, errorMessage } from '@/api/client'
import CredentialPicker from '@/components/CredentialPicker.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Textarea } from '@/components/ui/textarea'
import type { Config } from '../schema'
import { entries, parseSkill, record, skillFile } from './agentLibrary'

const props = defineProps<{ config: Config; nodeId: string; field: 'tools' | 'skills' }>()
const emit = defineEmits<{ change: [value: string] }>()
const error = ref('')
const notice = ref('')
const busy = ref(false)
const credential = ref<string>()
const tools = ref<Record<string, unknown>[]>([])
const alias = ref('')
const selected = ref<Record<string, unknown>>()
const skills = ref<Record<string, unknown>[]>([])
const more = ref(false)
const offset = ref(0)
const name = ref('')
const description = ref('')
const instructions = ref('')
const aliases = ref('')
const bindings = ref<Record<string, string>>({})
const revision = ref('')
const draftId = ref('')
const compared = ref('')
const attached = computed(() => {
  try { return entries(props.config.skills) }
  catch { return [] }
})
function pinLabel(id: unknown) {
  const skill = skills.value.find(item => item.id === id)
  return skill ? `${skill.name} v${skill.revision}` : String(id)
}
const required = computed(() => aliases.value.split(',').map(s => s.trim()).filter(Boolean))
const file = computed(() => skillFile(name.value, description.value, instructions.value))
const toolNames = computed(() => {
  try { return entries(props.config.tools).flatMap(t => typeof t.name === 'string' ? [t.name] : []) }
  catch { return [] }
})
const previous = computed(() => {
  try { return entries(props.config.tools).find(t => t.name === alias.value) }
  catch { return undefined }
})
watch(credential, () => { tools.value = []; selected.value = undefined })

async function perform(action: () => Promise<void> | void) {
  busy.value = true
  error.value = notice.value = ''
  try { await action() }
  catch (e) { error.value = errorMessage(e) }
  finally { busy.value = false }
}

function toggle(event: Event) {
  if (props.field === 'skills' && event.target instanceof HTMLDetailsElement && event.target.open) void perform(list)
}

async function discover() {
  const id = credential.value
  selected.value = undefined
  tools.value = []
  const result = await credentialClient.discoverMcpTools({ credentialId: id })
  if (id !== credential.value) return
  tools.value = entries(result.toolsJson)
  if (!tools.value.length) notice.value = 'This server offers no tools.'
}

function bindTool() {
  const tool = selected.value
  if (!tool || !credential.value || !record(tool.schema) || tool.schema.type !== 'object') throw new Error('Select a tool with an object input schema.')
  if (!/^[\w-]{1,64}$/.test(alias.value)) throw new Error('Use 1–64 letters, digits, underscores or hyphens.')
  const list = entries(props.config.tools)
  if (previous.value && (previous.value.kind !== 'mcp' || previous.value.remoteTool !== tool.name || previous.value.credential !== credential.value)) {
    throw new Error('That alias is already in use. Choose another.')
  }
  const next = list.filter(t => t.name !== alias.value)
  next.push({ kind: 'mcp', name: alias.value, remoteTool: tool.name, credential: credential.value, pinned: true, description: tool.description, schema: tool.schema })
  if (next.length > (entries(props.config.skills).length ? 15 : 16)) throw new Error('No tool slots left.')
  emit('change', JSON.stringify(next, null, 2))
  notice.value = `Bound ${alias.value}.`
}

async function list(start = 0) {
  const response = await credentialClient.agentLibrary({ operation: 'list', offset: start })
  const page: unknown = JSON.parse(response.resultJson)
  if (!record(page)) throw new Error('Invalid library response.')
  skills.value = entries(page.skills)
  more.value = page.more === true
  offset.value = start
}

async function preview(id: string) {
  const response = await credentialClient.agentLibrary({ operation: 'get', id })
  const skill: unknown = JSON.parse(response.resultJson)
  if (!record(skill) || typeof skill.name !== 'string' || typeof skill.description !== 'string' ||
      typeof skill.instructions !== 'string' || !Array.isArray(skill.aliases) || !skill.aliases.every(a => typeof a === 'string')) throw new Error('Invalid skill revision.')
  compared.value = name.value === skill.name && (instructions.value !== skill.instructions ||
    description.value !== skill.description || aliases.value !== skill.aliases.join(', '))
    ? `${file.value}\nRequired aliases: ${aliases.value || 'none'}` : ''
  name.value = skill.name
  description.value = skill.description
  instructions.value = skill.instructions
  aliases.value = skill.aliases.join(', ')
  const saved = attached.value.find(pin => pin.id === id)?.bindings
  bindings.value = Object.fromEntries(skill.aliases.map(a => [a, record(saved) && typeof saved[a] === 'string'
    ? saved[a] : toolNames.value.includes(a) ? a : '']))
  revision.value = skill.revision ? id : ''
  draftId.value = skill.revision ? '' : id
}

async function save(operation: 'save' | 'publish' | 'archive') {
  const response = await credentialClient.agentLibrary({ operation, id: draftId.value, name: name.value, description: description.value, instructions: instructions.value, aliases: required.value })
  draftId.value = revision.value = ''
  await list()
  if (operation !== 'archive') {
    const result: unknown = JSON.parse(response.resultJson)
    if (record(result) && typeof result.id === 'string') await preview(result.id)
  }
  notice.value = { save: 'Draft saved.', publish: 'Revision published. Review the bindings before attaching.', archive: 'Skill archived. Existing pins still work.' }[operation]
}

function attach() {
  const list = entries(props.config.skills)
  if (list.length >= 8 || list.some(s => s.id === revision.value)) throw new Error('Attach up to eight distinct revisions.')
  if (toolNames.value.length >= 16 || toolNames.value.includes('load_skill')) throw new Error('Reserve one tool slot and the name load_skill.')
  if (required.value.some(a => !toolNames.value.includes(bindings.value[a]))) throw new Error('Choose a configured tool for each alias.')
  list.push({ id: revision.value, bindings: bindings.value })
  emit('change', JSON.stringify(list, null, 2))
  notice.value = `Attached ${name.value}.`
}

async function importFile(event: Event) {
  const input = event.target
  if (!(input instanceof HTMLInputElement)) return
  const source = input.files?.[0]
  if (!source) return
  if (source.name !== 'SKILL.md' || source.size > 20000) throw new Error('Select a single SKILL.md under 20 KB.')
  const draft = parseSkill(await source.text())
  name.value = draft.name
  description.value = draft.description
  instructions.value = draft.instructions
  aliases.value = revision.value = draftId.value = compared.value = ''
  notice.value = `Review the instructions and add required aliases before saving. ${draft.ignored.length ? `Ignored: ${draft.ignored.join(', ')}` : ''}`
}
</script>

<template>
  <details
    class="text-sm"
    @toggle="toggle"
  >
    <summary class="cursor-pointer font-medium">
      {{ field === 'tools' ? 'Browse MCP tools' : 'Skill library' }}
    </summary>
    <fieldset
      :disabled="busy"
      class="grid min-w-0 gap-2 py-2"
    >
      <template v-if="field === 'tools'">
        <CredentialPicker
          v-model="credential"
          :input-id="`${nodeId}-mcp`"
          :types="['mcpServer']"
          :disabled="busy"
        />
        <Button
          type="button"
          variant="outline"
          :disabled="!credential"
          @click="perform(discover)"
        >
          Find tools
        </Button>
        <button
          v-for="tool in tools"
          :key="String(tool.name)"
          type="button"
          class="border-b py-1 text-left break-all hover:underline"
          @click="selected = tool; alias = String(tool.name)"
        >
          {{ tool.name }}
        </button>
        <template v-if="selected">
          <label>Local alias<Input v-model="alias" /></label>
          <template v-if="previous">
            Saved binding<pre>{{ JSON.stringify(previous, null, 2) }}</pre>
          </template>
          Server definition<pre>{{ JSON.stringify(selected, null, 2) }}</pre>
          <Button
            type="button"
            @click="perform(bindTool)"
          >
            {{ previous ? 'Accept updated definition' : 'Allow tool' }}
          </Button>
        </template>
      </template>
      <template v-else>
        <div
          v-for="(pin, index) in attached"
          :key="String(pin.id)"
          class="flex items-center justify-between gap-2"
        >
          <button
            type="button"
            class="truncate text-left hover:underline"
            @click="perform(() => preview(String(pin.id)))"
          >
            Attached · {{ pinLabel(pin.id) }}
          </button>
          <Button
            type="button"
            variant="outline"
            @click="emit('change', JSON.stringify(attached.filter((_, i) => i !== index), null, 2))"
          >
            Detach
          </Button>
        </div>
        <button
          v-for="skill in skills"
          :key="String(skill.id)"
          type="button"
          class="flex justify-between gap-2 border-b py-1 text-left hover:underline"
          @click="perform(() => preview(String(skill.id)))"
        >
          <span class="truncate">{{ skill.name }}</span><span>{{ skill.revision ? `v${skill.revision}` : 'Draft' }}</span>
        </button>
        <div
          v-if="offset || more"
          class="flex justify-between"
        >
          <Button
            variant="outline"
            :disabled="!offset"
            @click="perform(() => list(offset - 20))"
          >
            Previous
          </Button>
          <Button
            variant="outline"
            :disabled="!more"
            @click="perform(() => list(offset + 20))"
          >
            Next
          </Button>
        </div>
        <label>Import SKILL.md<Input
          type="file"
          accept=".md"
          @change="perform(() => importFile($event))"
        /></label>
        <details v-if="compared">
          <summary class="cursor-pointer">
            Compare with previous selection
          </summary>
          <pre>{{ compared }}</pre>
        </details>
        <div
          class="grid gap-2"
          @input="revision = draftId = ''"
        >
          <label>Name<Input
            v-model="name"
            placeholder="triage-ticket"
          /></label>
          <label>When to use it<Textarea v-model="description" /></label>
          <label>Instructions<Textarea
            v-model="instructions"
            rows="6"
          /></label>
          <label>Required aliases, comma-separated<Input
            v-model="aliases"
            placeholder="lookup_order, draft_reply"
          /></label>
        </div>
        <div class="flex flex-wrap gap-2">
          <Button
            type="button"
            variant="outline"
            @click="perform(() => save('save'))"
          >
            Save draft
          </Button>
          <Button
            type="button"
            variant="outline"
            :disabled="!draftId"
            @click="perform(() => save('publish'))"
          >
            Publish saved draft
          </Button>
          <a
            class="self-center underline"
            download="SKILL.md"
            :href="`data:text/markdown;charset=utf-8,${encodeURIComponent(file)}`"
          >Export</a>
        </div>
        <template v-if="revision">
          <label
            v-for="key in required"
            :key="key"
          >{{ key }}
            <select
              v-model="bindings[key]"
              class="w-full rounded-md border bg-background p-2"
            >
              <option value="">Select allowed tool</option>
              <option
                v-for="tool in toolNames"
                :key="tool"
              >{{ tool }}</option>
            </select>
          </label>
          <Button
            type="button"
            @click="perform(attach)"
          >
            Attach revision
          </Button>
        </template>
        <details v-if="name">
          <summary class="cursor-pointer">
            Archive skill
          </summary>
          <Button
            type="button"
            variant="destructive"
            @click="perform(() => save('archive'))"
          >
            Archive all revisions of {{ name }}
          </Button>
        </details>
      </template>
    </fieldset>
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
    </p>
    <p
      role="status"
      class="text-muted-foreground"
    >
      {{ busy ? 'Loading…' : notice }}
    </p>
  </details>
</template>

<style scoped>
pre { max-height: 14rem; overflow: auto; font-size: .75rem; white-space: pre-wrap; overflow-wrap: anywhere; }
</style>
