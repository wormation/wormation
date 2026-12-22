<script setup lang="ts">
import { computed, onBeforeUnmount, ref } from 'vue'
import { credentialClient } from '@/api/client'
import { record } from '@/flow/fields/agentLibrary'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import type { AgentSkill } from '@/gen/wormation/v1/credential_pb'

interface Review {
  key: string
  description: string
  instructions: string
  aliases: string[]
  matches: AgentSkill[]
  choice: string
  name: string
  identical: boolean
}
type Choices = Record<string, string>
const reviews = ref<Review[]>([])
const open = ref(false)
let complete: ((value: Choices | undefined) => void) | undefined

function finish(confirm = false) {
  open.value = false
  complete?.(
    confirm
      ? Object.fromEntries(
          reviews.value.map((row) => [row.key, row.choice === 'create' ? `create:${row.name}` : row.choice]),
        )
      : undefined,
  )
  complete = undefined
  reviews.value = []
}
onBeforeUnmount(() => finish())
const ready = computed(() =>
  reviews.value.every((r) => r.choice && (r.choice !== 'create' || /^[\w-]{1,64}$/.test(r.name))),
)

async function review(document: unknown): Promise<Choices | undefined> {
  if (!record(document)) return {}
  if (['members', 'flows', 'batches'].filter(key => key in document).length > 1) {
    throw new Error('Expected a single flow bundle, fleet or package.')
  }
  const flows = Array.isArray(document.batches)
    ? document.batches.flat()
    : (document.members ?? document.flows)
  if (!Array.isArray(flows)) return {}
  const rows = new Map<string, Review>()
  const names = new Set<string>()
  for (const flow of flows) {
    if (!record(flow) || !record(flow.skills)) continue
    for (const [key, skill] of Object.entries(flow.skills)) {
      if (rows.has(key)) continue
      if (
        !record(skill) ||
        typeof skill.name !== 'string' ||
        !/^[\w-]{1,64}$/.test(skill.name) ||
        typeof skill.revision !== 'number' ||
        key !== `${skill.name}@${skill.revision}` ||
        typeof skill.description !== 'string' ||
        typeof skill.instructions !== 'string' ||
        !Array.isArray(skill.aliases) ||
        !skill.aliases.every((a) => typeof a === 'string') ||
        !record(skill.purposes)
      ) {
        throw new Error('Invalid bundled skill')
      }
      const aliases: string[] = skill.aliases
      const purposes = skill.purposes
      const existing: AgentSkill[] = []
      for (;;) {
        const page = await credentialClient.getAgentSkillHistory({
          name: skill.name,
          offset: existing.length,
        })
        existing.push(...page.skills)
        if (!page.more || !page.skills.length) break
      }
      const matches = existing.filter(
        (s) => s.revision > 0 && JSON.stringify(s.aliases) === JSON.stringify(aliases),
      )
      const same = matches.find(
        (s) =>
          s.description === skill.description &&
          s.instructions === skill.instructions &&
          aliases.every((a) => s.purposes[a] === purposes[a]),
      )
      const conflict = existing.length > 0 || names.has(skill.name)
      names.add(skill.name)
      rows.set(key, {
        key,
        description: skill.description,
        instructions: skill.instructions,
        aliases,
        matches,
        identical: !!same,
        choice: same ? `reuse:${same.id}` : conflict ? '' : 'create',
        name: conflict ? '' : skill.name,
      })
    }
  }
  if (!rows.size) return {}
  reviews.value = [...rows.values()]
  open.value = true
  return new Promise((resolve) => {
    complete = resolve
  })
}
defineExpose({ review })
</script>
<template>
  <Dialog
    :open="open"
    @update:open="
      (v) => {
        if (!v) finish()
      }
    "
  >
    <DialogContent class="max-h-[90dvh] overflow-auto">
      <DialogTitle>Review bundled skills</DialogTitle>
      <DialogDescription>
        Review the instructions before importing. New skills are published in this tenant. Tool bindings keep
        their aliases.
      </DialogDescription>
      <article
        v-for="row in reviews"
        :key="row.key"
        class="grid min-w-0 gap-2 border-t pt-3 text-sm wrap-anywhere"
      >
        <h3 class="font-semibold">
          {{ row.key }}
        </h3>
        <p>{{ row.description }}</p>
        <pre class="max-h-44 overflow-auto whitespace-pre-wrap rounded bg-muted p-2">{{
          row.instructions
        }}</pre>
        <p v-if="row.aliases.length">
          Required tools: {{ row.aliases.join(', ') }}
        </p>
        <p v-if="row.identical">
          Reuse identical revision v{{ row.matches.find((s) => `reuse:${s.id}` === row.choice)?.revision }}
        </p>
        <template v-else>
          <label>Destination
            <select
              v-model="row.choice"
              class="block w-full rounded border bg-background p-2"
            >
              <option
                value=""
                disabled
              >
                Name in use. Choose a destination
              </option>
              <option value="create">Create a new skill</option>
              <option
                v-for="s in row.matches"
                :key="s.id"
                :value="`reuse:${s.id}`"
              >
                Use local {{ s.name }} v{{ s.revision }} instead
              </option>
            </select>
          </label>
          <label v-if="row.choice === 'create'">New skill name<input
            v-model="row.name"
            class="block w-full rounded border p-2"
            maxlength="64"
          ></label>
          <pre
            v-else-if="row.choice"
            class="max-h-44 overflow-auto whitespace-pre-wrap"
          >{{ row.matches.find((s) => `reuse:${s.id}` === row.choice)?.instructions }}</pre>
        </template>
      </article>
      <div class="flex flex-wrap justify-end gap-2">
        <Button
          variant="outline"
          @click="finish()"
        >
          Cancel
        </Button>
        <Button
          :disabled="!ready"
          @click="finish(true)"
        >
          Confirm import
        </Button>
      </div>
    </DialogContent>
  </Dialog>
</template>
