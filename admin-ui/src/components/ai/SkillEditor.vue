<script setup lang="ts">
import { create } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { useEventListener } from '@vueuse/core'
import { computed, onMounted, ref } from 'vue'
import { toast } from 'vue-sonner'
import { credentialClient as api, errorMessage } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Textarea } from '@/components/ui/textarea'
import { useConfirm } from '@/composables/useConfirm'
import { useLibraryPage } from '@/composables/useLibraryPage'
import { skillFile } from '@/flow/fields/agentLibrary'
import { useAppAssistant } from '@/composables/useAppAssistant'
import { useAuthStore } from '@/stores/auth'
import SkillAssistant from './SkillAssistant.vue'
import SkillUpload from './SkillUpload.vue'
import NoteBody from '@/flow/NoteBody.vue'
import { AgentSkillSchema, type AgentSkill, type AgentSkillUse } from '@/gen/wormation/v1/credential_pb'
import SkillDiff from './SkillDiff.vue'
import SkillMarkdown from './SkillMarkdown.vue'
import { skillText } from './skillText'

const props = defineProps<{ id: string; folder?: string; destination?: string; upload?: boolean }>()
const emit = defineEmits<{ created: [id: string]; published: [skill: AgentSkill]; cancelUpload: [] }>()
const { available } = useAppAssistant()
const auth = useAuthStore()
const uploading = ref(props.upload)
const confirm = useConfirm()
const saved = ref(create(AgentSkillSchema))
/** Folder of the saved skill, or the one a new skill is created in. */
const folderId = ref(props.folder ?? '')
const name = ref('')
const description = ref('')
const instructions = ref('')
const tools = ref<{ alias: string; purpose: string }[]>([])
const preview = ref(false)
const busy = ref(false)
const ready = ref(false)
const error = ref('')
const ignored = ref<string[]>([])
const reviewing = ref(false)
const conflict = ref<AgentSkill>()
const from = ref('')
const to = ref('')
const data = computed(() => ({
  name: name.value, description: description.value, instructions: instructions.value,
  aliases: tools.value.map(t => t.alias),
  purposes: Object.fromEntries(tools.value.filter(t => t.purpose).map(t => [t.alias, t.purpose])),
}))
const bytes = computed(() => new TextEncoder().encode(instructions.value).length)
const dirty = computed(() => skillText(data.value) !== skillText(saved.value))
const download = computed(() => `data:text/markdown;charset=utf-8,${encodeURIComponent(skillFile(name.value, description.value, instructions.value))}`)
const history = useLibraryPage<AgentSkill>(async (offset, signal) => {
  const { skills, more } = await api.getAgentSkillHistory({ id: saved.value.id || props.id, offset }, { signal })
  return { items: skills, nextOffset: more ? offset + skills.length : undefined }
})
const usage = useLibraryPage<AgentSkillUse>(async (offset, signal) => {
  const { uses, more } = await api.getAgentSkillUsage({ name: saved.value.name, offset }, { signal })
  return { items: uses, nextOffset: more ? offset + uses.length : undefined }
})
const revisions = computed(() => history.items.value.filter(s => s.revision > 0))
const latest = computed(() => revisions.value[0])
const before = computed(() => revisions.value.find(s => s.id === from.value))
const after = computed(() => history.items.value.find(s => s.id === to.value))

function canLeave() {
  return !dirty.value || window.confirm('Discard unsaved skill changes?')
}
const title = computed(() => {
  if (!ready.value && props.id !== 'new') return error.value ? 'Skill unavailable' : 'Loading skill…'
  return name.value.trim() || (saved.value.id ? 'Untitled skill' : 'New skill')
})
defineExpose({ canLeave, title, dirty, folderId })
useEventListener(window, 'beforeunload', event => {
  if (dirty.value) event.preventDefault()
})

function fill(s: AgentSkill) {
  name.value = s.name
  description.value = s.description
  instructions.value = s.instructions
  tools.value = s.aliases.map(alias => ({ alias, purpose: Object.hasOwn(s.purposes, alias) ? s.purposes[alias] : '' }))
  ignored.value = []
  reviewing.value = false
  error.value = ''
}

async function load() {
  if (props.id !== 'new' || saved.value.id) {
    await history.restart()
    const current = history.items.value[0]
    if (!current || current.revision !== 0) throw new Error('Skill draft unavailable.')
    saved.value = current
    folderId.value = current.folderId
    fill(current)
    from.value = latest.value?.id ?? ''
    to.value = current.id
    await usage.restart()
  }
  ready.value = true
}

async function perform(action: () => Promise<void>) {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try { await action() }
  catch (e) {
    error.value = errorMessage(e)
    if (e instanceof ConnectError && e.code === Code.FailedPrecondition && saved.value.id) {
      await history.restart()
      conflict.value = history.items.value[0]
    }
  } finally { busy.value = false }
}
onMounted(() => perform(load))

function resolve(current: AgentSkill, keep: boolean) {
  saved.value = current
  if (!keep) fill(current)
  conflict.value = undefined
  reviewing.value = false
  error.value = ''
}

async function save() {
  const { id, version } = saved.value
  const { draft } = await api.saveAgentSkill({
    draft: { ...data.value, id, version }, folderId: id ? '' : folderId.value,
  }).catch((e: unknown) => {
    if (id || !folderId.value || !(e instanceof ConnectError) || e.code !== Code.NotFound) throw e
    folderId.value = ''
    throw new Error('The folder is no longer available. Save again to create the skill without a folder.', { cause: e })
  })
  if (!draft) throw new Error('Missing saved draft.')
  const created = !saved.value.id
  saved.value = draft
  fill(draft)
  toast.success('Draft saved')
  if (created) emit('created', draft.id)
  await load()
}

async function publish() {
  const { id, name, version } = saved.value
  const { skill } = await api.publishAgentSkill({ id, name, version })
  if (!skill) throw new Error('Missing published revision.')
  emit('published', skill)
  toast.success(`Published ${skill.name} v${skill.revision}. Existing pins are unchanged.`)
  await load()
}

function duplicate() {
  saved.value = create(AgentSkillSchema)
  name.value = ''
  reviewing.value = false
  conflict.value = undefined
  error.value = ''
}

function setText(parsed: Pick<AgentSkill, 'name' | 'description' | 'instructions'>) {
  name.value = parsed.name
  description.value = parsed.description
  instructions.value = parsed.instructions
  error.value = ''
}

function importFile(parsed: Pick<AgentSkill, 'name' | 'description' | 'instructions'> & { ignored: string[] }) {
  if (!canLeave()) return
  uploading.value = false
  setText(parsed)
  ignored.value = parsed.ignored
  tools.value = []
  preview.value = false
}

function cancelUpload() {
  uploading.value = false
  if (props.upload && !dirty.value) emit('cancelUpload')
}

async function restore(s: AgentSkill) {
  if (await confirm({ title: `Restore v${s.revision} as draft?`, message: 'This replaces the text in the editor. Save draft to keep it.', confirmLabel: 'Restore as draft' })) fill(s)
}
</script>

<template>
  <div
    class="space-y-5 text-sm"
    :aria-busy="busy"
  >
    <header class="flex flex-wrap items-center gap-2">
      <h1 class="mr-auto text-xl font-semibold wrap-anywhere max-sm:basis-full">
        {{ title }}
      </h1>
      <span v-if="saved.archived">Archived</span>
      <span
        v-else-if="dirty"
        class="text-muted-foreground"
      >Unsaved changes</span>
      <Button
        v-if="saved.id"
        variant="outline"
        :disabled="busy || !!conflict"
        @click="duplicate"
      >
        Duplicate
      </Button>
      <Button
        v-if="ready && !saved.archived"
        variant="outline"
        :disabled="busy || !dirty || !!conflict || bytes > 16384"
        @click="perform(save)"
      >
        Save draft
      </Button>
      <Button
        v-if="saved.id && !saved.archived"
        :disabled="busy || dirty || !!conflict || reviewing || (latest && skillText(latest) === skillText(saved))"
        @click="reviewing = true"
      >
        Publish
      </Button>
    </header>
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
      <Button
        v-if="!ready"
        variant="outline"
        :disabled="busy"
        @click="perform(load)"
      >
        Retry
      </Button>
    </p>
    <section
      v-if="conflict"
      class="space-y-3 rounded-md border p-4"
    >
      <h2 class="font-semibold">
        Saved draft (−) and your changes (+)
      </h2>
      <SkillDiff
        :before="skillText(conflict)"
        :after="skillText(data)"
      />
      <div class="flex flex-wrap gap-2">
        <Button
          variant="outline"
          @click="resolve(conflict, false)"
        >
          Load saved draft
        </Button>
        <Button
          v-if="!conflict.archived"
          @click="resolve(conflict, true)"
        >
          Keep editing my copy
        </Button>
      </div>
    </section>
    <section
      v-else-if="reviewing"
      class="space-y-3 rounded-md border p-4"
    >
      <h2 class="font-semibold">
        {{ latest ? `Changes since v${latest.revision}` : 'First publication' }}
      </h2>
      <SkillDiff
        :before="latest ? skillText(latest) : ''"
        :after="skillText(saved)"
      />
      <p>Agents keep their current revision until you update each pin.</p>
      <div class="flex gap-2">
        <Button
          :disabled="busy"
          @click="perform(publish)"
        >
          Confirm publication
        </Button>
        <Button
          variant="outline"
          :disabled="busy"
          @click="reviewing = false"
        >
          Cancel
        </Button>
      </div>
    </section>
    <template v-if="ready">
      <SkillAssistant
        v-if="available && !saved.archived && !reviewing && !busy && !conflict && !uploading"
        :key="`${auth.user?.id}:${auth.user?.tenantId}:${saved.id}`"
        :draft="data"
        :version="saved.version"
        :locked="!!saved.id && !!latest"
        @change="setText"
      />
      <SkillUpload
        v-if="uploading && !saved.id"
        :key="`${auth.user?.id}:${auth.user?.tenantId}:${folderId}`"
        :destination="destination ?? (folderId ? 'Selected folder' : 'Unfiled')"
        @accept="importFile"
        @cancel="cancelUpload"
      />
      <fieldset
        :disabled="busy || saved.archived || reviewing"
        class="grid min-w-0 items-start gap-5 lg:grid-cols-[minmax(0,1fr)_20rem]"
      >
        <div class="min-w-0 space-y-4">
          <label class="block space-y-1">Name
            <Input
              v-model="name"
              :readonly="!!saved.id && !!latest"
              maxlength="64"
              placeholder="triage-ticket"
            />
          </label>
          <label class="block space-y-1">When to use it
            <Textarea
              v-model="description"
              rows="2"
              placeholder="Investigate an order status question before replying."
            />
          </label>
          <div class="flex flex-wrap items-center gap-2">
            <h2 class="mr-auto font-medium">
              Instructions
            </h2>
            <span :class="bytes > 16384 ? 'text-destructive' : 'text-muted-foreground'">{{ bytes }} / 16,384 bytes</span>
            <Button
              size="sm"
              variant="outline"
              @click="preview = !preview"
            >
              {{ preview ? 'Edit Markdown' : 'Preview' }}
            </Button>
          </div>
          <div
            v-if="preview || saved.archived"
            class="min-h-72 rounded-md border p-4"
          >
            <NoteBody
              :text="instructions"
              :selected="true"
              font-size="medium"
            />
          </div>
          <SkillMarkdown
            v-else
            :key="String(reviewing || busy)"
            v-model="instructions"
            :readonly="reviewing || busy"
          />
        </div>
        <aside class="min-w-0 space-y-4">
          <h2 class="font-semibold">
            Required tools · {{ tools.length }} / 15
          </h2>
          <p class="text-muted-foreground">
            Use the alias in your instructions. The purpose is visible only to editors.
          </p>
          <div
            v-for="(tool, i) in tools"
            :key="i"
            class="space-y-2 border-t pt-3"
          >
            <div class="flex gap-2">
              <Input
                v-model="tool.alias"
                :aria-label="`Tool alias ${i+1}`"
                placeholder="lookup"
              />
              <Button
                variant="ghost"
                :aria-label="`Remove tool ${i+1}`"
                @click="tools.splice(i, 1)"
              >
                Remove
              </Button>
            </div>
            <Input
              v-model="tool.purpose"
              :aria-label="`Tool purpose ${i+1}`"
              placeholder="Check the order status"
            />
          </div>
          <Button
            variant="outline"
            :disabled="tools.length >= 15"
            @click="tools.push({ alias: '', purpose: '' })"
          >
            Add required tool
          </Button>
          <Button
            v-if="!saved.id"
            variant="outline"
            @click="uploading = true"
          >
            Upload skill
          </Button>
          <p
            v-if="ignored.length"
            role="status"
          >
            Ignored keys: {{ ignored.join(', ') }}
          </p>
          <a
            class="block underline"
            :href="download"
            download="SKILL.md"
          >Export SKILL.md</a>
        </aside>
      </fieldset>
      <template v-if="saved.id">
        <section class="space-y-3 border-t pt-4">
          <h2 class="font-semibold">
            History
          </h2>
          <p
            v-if="history.error.value"
            role="alert"
          >
            {{ history.error.value }}
          </p>
          <p v-if="!latest">
            No published revisions.
          </p>
          <template v-else>
            <div class="flex flex-wrap items-center gap-2">
              <select
                v-model="from"
                aria-label="Compare from"
                class="rounded-md border bg-background p-2"
              >
                <option
                  v-for="s in revisions"
                  :key="s.id"
                  :value="s.id"
                >
                  v{{ s.revision }}
                </option>
              </select>
              with
              <select
                v-model="to"
                aria-label="Compare to"
                class="rounded-md border bg-background p-2"
              >
                <option
                  v-for="s in history.items.value"
                  :key="s.id"
                  :value="s.id"
                >
                  {{ s.revision ? `v${s.revision}` : 'Saved draft' }}
                </option>
              </select>
              <Button
                v-if="history.nextOffset.value"
                variant="outline"
                :disabled="history.pending.value"
                @click="history.load(history.nextOffset.value)"
              >
                Load older revisions
              </Button>
              <Button
                v-if="before && !saved.archived"
                variant="outline"
                :disabled="busy || reviewing || !!conflict"
                @click="restore(before)"
              >
                Restore v{{ before.revision }} as draft
              </Button>
            </div>
            <SkillDiff
              v-if="before && after"
              :before="skillText(before)"
              :after="skillText(after)"
            />
          </template>
        </section>
        <section class="space-y-3 border-t pt-4">
          <h2 class="font-semibold">
            Used by
          </h2>
          <p
            v-if="usage.error.value"
            role="alert"
          >
            {{ usage.error.value }}
          </p>
          <p v-else-if="!usage.items.value.length && !usage.pending.value">
            No flows use this skill.
          </p>
          <p
            v-for="u in usage.items.value"
            :key="`${u.flowId}:${u.nodeId}:${u.revision}:${u.draft}`"
            class="wrap-anywhere"
          >
            <RouterLink
              :to="`/flows/${u.flowId}`"
              class="underline"
            >{{ u.flowName }}</RouterLink>
            · {{ u.nodeName }} · v{{ u.revision }} · {{ u.published && u.draft ? 'Draft and published' : u.published ? 'Published' : 'Draft' }}
          </p>
          <Button
            v-if="usage.nextOffset.value"
            variant="outline"
            :disabled="usage.pending.value"
            @click="usage.load(usage.nextOffset.value)"
          >
            Load more
          </Button>
        </section>
      </template>
    </template>
  </div>
</template>
