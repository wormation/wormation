<script setup lang="ts">
import { Plus, Search } from '@lucide/vue'
import { ref, watch } from 'vue'
import { toast } from 'vue-sonner'
import { credentialClient, errorMessage } from '@/api/client'
import { Button } from '@/components/ui/button'
import AiNavigation from '@/components/ai/AiNavigation.vue'
import { Input } from '@/components/ui/input'
import { useConfirm } from '@/composables/useConfirm'
import { useLibraryPage } from '@/composables/useLibraryPage'
import { formatTime } from '@/flow/runview'
import type { AgentSkillSummary } from '@/gen/wormation/v1/credential_pb'

const confirm = useConfirm()
const search = ref('')
const archived = ref(false)
const busy = ref(false)
const { items, pending, error, load, restart, nextOffset } = useLibraryPage<AgentSkillSummary>(async (offset, signal) => {
  const { skills, more } = await credentialClient.listAgentSkills({ search: search.value, archived: archived.value, offset }, { signal })
  return { items: skills, nextOffset: more ? offset + skills.length : undefined }
})
watch([search, archived], () => restart(), { immediate: true })

async function change(name: string) {
  const restore = archived.value
  if (!restore && !await confirm({ title: `Archive ${name}?`, message: 'Existing pins will keep working. You can restore the skill later.', confirmLabel: 'Archive' })) return
  busy.value = true
  try {
    if (restore) await credentialClient.restoreAgentSkill({ name })
    else await credentialClient.archiveAgentSkill({ name })
    toast.success(restore ? 'Skill restored' : 'Skill archived')
    await restart()
  } catch (e) { error.value = errorMessage(e) }
  finally { busy.value = false }
}
</script>

<template>
  <section class="mx-auto max-w-6xl space-y-5 p-4 sm:p-6">
    <AiNavigation />
    <header class="flex items-center justify-between gap-3">
      <h1 class="text-2xl font-semibold">
        Skills
      </h1>
      <Button as-child>
        <RouterLink to="/ai/skills/new"><Plus /> New skill</RouterLink>
      </Button>
    </header>
    <div class="flex items-center gap-4">
      <div class="relative min-w-0 max-w-lg flex-1">
        <Search class="absolute top-2.5 left-3 size-4 text-muted-foreground" />
        <Input
          v-model="search"
          class="pl-9"
          type="search"
          aria-label="Search skills"
          placeholder="Search by name or description"
        />
      </div>
      <label class="flex items-center gap-2 text-sm"><input
        v-model="archived"
        type="checkbox"
      > Archived</label>
    </div>
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
    </p>
    <p
      v-else-if="!items.length"
      role="status"
      class="border-t py-8 text-muted-foreground"
    >
      {{ pending ? 'Loading skills…' : search || archived ? 'No matching skills.' : 'Create a skill to share instructions and required tools across AI Agents.' }}
    </p>
    <ul class="divide-y border-y text-sm">
      <li
        v-for="s in items"
        :key="s.id"
        class="flex flex-wrap items-center gap-3 py-4"
      >
        <RouterLink
          :to="`/ai/skills/${s.id}`"
          class="min-w-0 basis-full wrap-anywhere sm:flex-1"
        >
          <strong class="font-semibold hover:underline">{{ s.name }}</strong>
          <p class="text-muted-foreground">{{ s.description }}</p>
        </RouterLink>
        <span>{{ s.latest ? `v${s.latest}` : 'Draft' }}<span
          v-if="s.latest && s.changed"
          class="ml-2 text-muted-foreground"
        >Unpublished changes</span></span>
        <span>{{ s.flows }} {{ s.flows === 1 ? 'flow' : 'flows' }}</span>
        <time
          :datetime="s.updatedAt"
          class="text-muted-foreground"
        >{{ formatTime(s.updatedAt) }}</time>
        <Button
          size="sm"
          variant="outline"
          :disabled="busy"
          @click="change(s.name)"
        >
          {{ archived ? 'Restore' : 'Archive' }}
        </Button>
      </li>
    </ul>
    <Button
      v-if="nextOffset"
      variant="outline"
      :disabled="pending"
      @click="load(nextOffset)"
    >
      Load more
    </Button>
  </section>
</template>
