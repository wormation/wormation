<script setup lang="ts">
import { computed, inject,ref, shallowRef, useTemplateRef, watch } from 'vue'
import { agentPreview } from '../preview'
import { credentialClient as api, errorMessage } from '@/api/client'
import SkillEditor from '@/components/ai/SkillEditor.vue'
import SkillDiff from '@/components/ai/SkillDiff.vue'
import { skillText } from '@/components/ai/skillText'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { useLibraryPage } from '@/composables/useLibraryPage'
import type { AgentSkill, AgentSkillSummary } from '@/gen/wormation/v1/credential_pb'
import { folderPath } from '../directory'
import NodeEditorDialog from '@/components/NodeEditorDialog.vue'
import { record } from './agentLibrary'

type Row = Record<string, unknown>
type Revision = { pinned: AgentSkill; latest: AgentSkill; draft: AgentSkill }
const props = defineProps<{ skills: Row[]; tools: Row[]; readonly?: boolean }>()
const emit = defineEmits<{ change: [value: Row[]] }>()
const toolNames = computed(() => props.tools.flatMap(t => typeof t.name === 'string' ? [t.name] : []))
const preview=inject(agentPreview,undefined)
function tryDraft(id:string){
  if(!preview?.available.value)return
  const ids=preview.drafts.value
  preview.drafts.value=ids.includes(id)?ids.filter(key=>key!==id):[...ids,id]
  preview.open.value=true
}
const metadata = shallowRef(new Map<unknown, Revision>())
const error = ref('')
const picking = ref(false)
const search = ref('')
const editing = ref('')
const editor = useTemplateRef('editor')
const selected = ref<{ skill: AgentSkill; index: number; previous?: AgentSkill }>()
const bindings = ref<Record<string,string>>({})
const { items, pending, error: listError, nextOffset, load, restart } = useLibraryPage<AgentSkillSummary>(async (offset,signal) => {
  const { skills,more } = await api.listAgentSkills({ search: search.value,offset },{ signal })
  return { items: skills, nextOffset: more ? offset + skills.length : undefined }
})
watch([picking,search], () => { if (picking.value) void restart() })

async function lookup(id: string, signal?: AbortSignal): Promise<Revision> {
  const page = await api.getAgentSkillHistory({ id },{ signal })
  const [draft,latest] = page.skills
  if (!draft || !latest) throw new Error('No published revision available.')
  const pinned = page.skills.find(s => s.id === id)
  if (pinned) return { draft, latest, pinned }
  // Old pins may precede the first page. Fetch the exact revision without loading its entire history.
  const raw: unknown = JSON.parse((await api.agentLibrary({ operation: 'get', id }, { signal })).resultJson)
  if (!record(raw) || typeof raw.revision !== 'number' || typeof raw.description !== 'string'
    || typeof raw.instructions !== 'string' || !Array.isArray(raw.aliases) || !raw.aliases.every(a => typeof a === 'string')) {
    throw new Error('Invalid pinned skill.')
  }
  const purposes = Object.fromEntries(Object.entries(record(raw.purposes) ? raw.purposes : {}).flatMap(([k,v]) => typeof v === 'string' ? [[k,v]] : []))
  return { draft,latest,pinned:{ ...latest,id,revision:raw.revision,description:raw.description,instructions:raw.instructions,aliases:raw.aliases,purposes } }
}
const refresh = ref(0)
watch([() => JSON.stringify(props.skills.map(s => s.id)), refresh], async (_,__,cleanup) => {
  const controller = new AbortController()
  cleanup(() => controller.abort())
  const result = new Map<unknown, Revision>()
  error.value = ''
  await Promise.all(props.skills.slice(0,8).map(async pin => {
    if (typeof pin.id !== 'string') return
    try { result.set(pin.id,await lookup(pin.id,controller.signal)) }
    catch (e) { if (!controller.signal.aborted) error.value = errorMessage(e) }
  }))
  if (!controller.signal.aborted) metadata.value = result
}, { immediate:true })

const cards = computed(() => props.skills.map((pin,index) => {
  const info = metadata.value.get(pin.id)
  const bound = record(pin.bindings) ? pin.bindings : {}
  const missing = info?.pinned.aliases.filter(a => typeof bound[a] !== 'string' || !toolNames.value.includes(bound[a])) ?? []
  return { index,info,missing,pin }
}))
function choose(skill: AgentSkill,index: number,previous?: AgentSkill) {
  selected.value = { skill,index,previous }
  const current = props.skills[index]?.bindings
  bindings.value = Object.fromEntries(skill.aliases.map(alias => {
    const saved = record(current) ? current[alias] : undefined
    return [alias,typeof saved === 'string' && toolNames.value.includes(saved) ? saved : toolNames.value.includes(alias) ? alias : '']
  }))
  picking.value = false
  error.value = ''
}
async function select(id: string) {
  try { choose((await lookup(id)).latest,props.skills.length) }
  catch (e) { error.value = errorMessage(e) }
}
function attach() {
  if (!selected.value || props.readonly) return
  const { skill,index } = selected.value
  if (props.skills.some((p,i) => i !== index && p.id === skill.id)) { error.value = 'This revision is already attached.'; return }
  if (skill.aliases.some(a => !toolNames.value.includes(bindings.value[a]))) { error.value = 'Choose a configured tool for every alias.'; return }
  const rows = [...props.skills]
  rows[index] = { ...rows[index], id: skill.id, bindings:bindings.value }
  emit('change',rows)
  selected.value = undefined
  error.value = ''
}
function close() {
  if (editor.value && !editor.value.canLeave()) return
  editing.value = ''
  refresh.value++
  if (picking.value) void restart()
}
</script>
<template>
  <p class="text-xs text-muted-foreground">
    {{ skills.length }} / 8 skills · reserve one tool slot for load_skill
  </p>
  <article
    v-for="{ index,info,missing,pin } in cards"
    :key="index"
    class="space-y-2 rounded-md border p-3 wrap-anywhere"
  >
    <template v-if="info">
      <strong>{{ info.pinned.name }} v{{ info.pinned.revision }}</strong>
      <p class="text-muted-foreground">
        {{ info.pinned.description }}
      </p>
      <p v-if="info.draft.archived">
        Archived · this pin still works
      </p>
      <p v-else-if="info.latest.id !== pin.id">
        Update available · v{{ info.latest.revision }}
      </p>
      <p
        v-if="missing.length"
        role="alert"
        class="text-destructive"
      >
        Missing bindings: {{ missing.join(', ') }}
      </p>
      <div
        v-if="!readonly && !selected"
        class="flex flex-wrap gap-2"
      >
        <Button
          size="sm"
          variant="outline"
          @click="editing = info.draft.id"
        >
          Edit
        </Button>
        <Button
          v-if="preview?.available.value"
          size="sm"
          variant="outline"
          :aria-pressed="preview.drafts.value.includes(info.pinned.id)"
          @click="tryDraft(info.pinned.id)"
        >
          {{ preview.drafts.value.includes(info.pinned.id)?'Use published revision':'Try draft' }}
        </Button>
        <Button
          v-if="info.pinned.aliases.length"
          size="sm"
          variant="outline"
          @click="choose(info.pinned,index)"
        >
          Bind tools
        </Button>
        <Button
          v-if="!info.draft.archived && info.latest.id !== pin.id"
          size="sm"
          variant="outline"
          @click="choose(info.latest,index,info.pinned)"
        >
          Review update
        </Button>
      </div>
    </template>
    <span v-else>{{ pin.id }}</span>
    <Button
      v-if="!readonly && !selected"
      size="sm"
      variant="ghost"
      @click="emit('change',skills.filter((_,i) => i !== index))"
    >
      Remove skill
    </Button>
  </article>
  <p
    v-if="error || listError"
    role="alert"
    class="text-destructive"
  >
    {{ error || listError }}
  </p>
  <template v-if="!readonly">
    <div
      v-if="selected"
      class="space-y-2 rounded-md border p-3"
    >
      <strong>{{ selected.skill.name }} v{{ selected.skill.revision }}</strong>
      <SkillDiff
        v-if="selected.previous"
        :before="skillText(selected.previous)"
        :after="skillText(selected.skill)"
      />
      <label
        v-for="alias in selected.skill.aliases"
        :key="alias"
        class="block wrap-anywhere"
      >
        {{ alias }} {{ selected.skill.purposes[alias] }}
        <select
          v-model="bindings[alias]"
          class="w-full rounded-md border bg-background p-2"
          :aria-label="`Bind ${alias}`"
        >
          <option value="">Select a tool</option>
          <option
            v-for="tool in toolNames"
            :key="tool"
          >{{ tool }}</option>
        </select>
      </label>
      <div class="flex flex-wrap gap-2">
        <Button
          size="sm"
          @click="attach"
        >
          {{ selected.previous ? 'Update pin' : 'Attach revision' }}
        </Button>
        <Button
          size="sm"
          variant="outline"
          @click="selected = undefined"
        >
          Cancel
        </Button>
      </div>
    </div>
    <div
      v-else-if="picking"
      class="grid gap-2"
    >
      <Input
        v-model="search"
        type="search"
        aria-label="Find a skill"
        placeholder="Find a skill"
      />
      <button
        v-for="s in items"
        :key="s.id"
        type="button"
        class="rounded-md border p-2 text-left wrap-anywhere hover:bg-accent"
        :disabled="!s.latest"
        @click="select(s.id)"
      >
        <strong>{{ s.name }} {{ s.latest ? `v${s.latest}` : '(draft)' }}</strong>
        <p>{{ s.description }}</p>
        <p
          v-if="s.folderPath.length"
          class="text-xs text-muted-foreground"
        >
          {{ folderPath(s.folderPath) }}
        </p>
      </button>
      <Button
        v-if="nextOffset"
        variant="outline"
        :disabled="pending"
        @click="load(nextOffset)"
      >
        Load more
      </Button>
      <Button
        variant="outline"
        @click="editing = 'new'"
      >
        New skill
      </Button>
      <Button
        variant="ghost"
        @click="picking = false"
      >
        Cancel
      </Button>
    </div>
    <Button
      v-else
      variant="outline"
      :disabled="skills.length >= 8 || tools.length >= 16 || toolNames.includes('load_skill')"
      @click="picking = true"
    >
      Add skill
    </Button>
    <NodeEditorDialog
      :open="!!editing"
      title="Skill library"
      description="Published changes do not update any agent automatically."
      @update:open="v => { if (!v) close() }"
    >
      <div class="overflow-auto p-5">
        <SkillEditor
          v-if="editing"
          :id="editing"
          ref="editor"
          @created="editing = $event"
        />
      </div>
    </NodeEditorDialog>
  </template>
</template>
