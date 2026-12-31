<script setup lang="ts">
import { onBeforeUnmount, ref, shallowRef } from 'vue'
import { credentialClient, errorMessage } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { parseSkill } from '@/flow/fields/agentLibrary'

defineProps<{ destination: string }>()
type Preview = ReturnType<typeof parseSkill> & { omitted: string[] }
const emit = defineEmits<{ accept: [value: Preview]; cancel: [] }>()
const preview = shallowRef<Preview>()
const acknowledged = ref(false)
const busy = ref(false)
const failure = ref('')
let request: AbortController | undefined
onBeforeUnmount(() => request?.abort())

async function select(event: Event) {
  if (!(event.target instanceof HTMLInputElement)) return
  const input = event.target
  const file = input.files?.[0]
  if (!file) return
  request?.abort()
  const { signal } = request = new AbortController()
  preview.value = undefined
  acknowledged.value = false
  failure.value = ''
  busy.value = true
  try {
    const markdown = file.name === 'SKILL.md'
    if (!markdown && !/\.(zip|skill)$/i.test(file.name)) throw new Error('Choose a .skill, .zip or SKILL.md file.')
    if (file.size > (markdown ? 20000 : 1024 * 1024)) throw new Error(markdown ? 'SKILL.md exceeds 20,000 bytes.' : 'Archive exceeds 1 MiB.')
    const content = new Uint8Array(await file.arrayBuffer())
    if (signal.aborted) return
    const result = markdown
      ? { ...parseSkill(new TextDecoder('utf-8', { fatal: true }).decode(content)), omitted: [] }
      : await credentialClient.previewAgentSkillUpload({ filename: file.name, content }, { signal })
    if (!signal.aborted) preview.value = result
  } catch (e) {
    if (!signal.aborted) {
      input.value = '' // Allow retrying the same file.
      failure.value = `${file.name}: ${errorMessage(e)}`
    }
  } finally {
    if (!signal.aborted) busy.value = false
  }
}
</script>

<template>
  <Dialog
    open
    @update:open="v => { if (!v) emit('cancel') }"
  >
    <DialogContent class="max-h-[90dvh] overflow-auto sm:max-w-2xl">
      <DialogTitle>Upload skill</DialogTitle>
      <DialogDescription>
        Choose a .skill or .zip up to 1 MiB (64 entries, 4 MiB expanded) containing one
        SKILL.md at the root or one folder down. You can also choose SKILL.md directly.
        SKILL.md can contain up to 20,000 bytes.
      </DialogDescription>
      <Input
        type="file"
        aria-label="Skill file"
        accept=".skill,.zip,.md"
        @change="select"
      />
      <p
        v-if="busy"
        role="status"
      >
        Checking file…
      </p>
      <p
        v-if="failure"
        role="alert"
        class="text-sm wrap-anywhere text-destructive"
      >
        {{ failure }}
      </p>
      <section
        v-if="preview"
        class="min-w-0 space-y-3 text-sm wrap-anywhere"
      >
        <p>Destination: <strong>{{ destination }}</strong></p>
        <div>
          <h3 class="font-semibold">
            {{ preview.name }}
          </h3>
          <p class="whitespace-pre-wrap">
            When to use it: {{ preview.description }}
          </p>
        </div>
        <p>File checks passed. Review what the instructions ask the agent to do before you use them.</p>
        <pre class="max-h-60 overflow-auto rounded-md border p-3 whitespace-pre-wrap">{{ preview.instructions }}</pre>
        <p v-if="preview.ignored.length">
          Ignored keys: {{ preview.ignored.join(', ') }}
        </p>
        <template v-if="preview.omitted.length">
          <p>These files will be unavailable to the agent: {{ preview.omitted.join(', ') }}</p>
          <label class="flex items-center gap-2">
            <input
              v-model="acknowledged"
              type="checkbox"
            >
            Import SKILL.md only
          </label>
        </template>
      </section>
      <DialogFooter>
        <Button
          variant="outline"
          @click="emit('cancel')"
        >
          Cancel
        </Button>
        <Button
          :disabled="!preview || (!!preview.omitted.length && !acknowledged)"
          @click="preview && emit('accept', preview)"
        >
          Open in editor
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
