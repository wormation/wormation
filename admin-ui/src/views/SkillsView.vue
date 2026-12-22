<script setup lang="ts">
import { Archive, ArchiveRestore, FileText, Plus } from '@lucide/vue'
import { computed, nextTick, ref, useTemplateRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { toast } from 'vue-sonner'
import { credentialClient, errorMessage } from '@/api/client'
import { Button } from '@/components/ui/button'
import AiDirectory from '@/components/ai/AiDirectory.vue'
import { TableCell, TableRow } from '@/components/ui/table'
import { useConfirm } from '@/composables/useConfirm'
import { useLibraryPage } from '@/composables/useLibraryPage'
import { formatTime } from '@/flow/runview'
import FlowRowMenu from '@/flow/FlowRowMenu.vue'
import type { AgentSkillSummary } from '@/gen/wormation/v1/credential_pb'
import { useAuthStore } from '@/stores/auth'

const confirm = useConfirm()
const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
const directory = useTemplateRef('directory')
const search = ref(typeof route.query.q === 'string' ? route.query.q : '')
const archived = ref(route.query.archived === '1')
const query = computed(() => ({ q: search.value || undefined, archived: archived.value ? '1' : undefined }))
const busy = ref(false)
const { items, pending, error, load, restart, nextOffset } = useLibraryPage<AgentSkillSummary>(async (offset, signal) => {
  const { skills, more } = await credentialClient.listAgentSkills({ search: search.value, archived: archived.value, offset }, { signal })
  return { items: skills, nextOffset: more ? offset + skills.length : undefined }
})
function clear() {
  search.value = ''
  archived.value = false
}
watch(() => auth.user?.tenantId, clear, { flush: 'sync' })
watch([search, archived, () => auth.user?.tenantId], async (_, previous, cleanup) => {
  if (previous.length) {
    void router.replace({ name: 'skills', query: query.value, state: { skillOrigin: null, skillOffset: null } })
    await restart()
    return
  }
  // Restore at most the pages preceding the selected row. Stop if the
  // user changes filters or leaves before the next page arrives.
  let cancelled = false
  cleanup(() => { cancelled = true })
  const { skillOrigin, skillOffset } = router.options.history.state
  await restart()
  if (typeof skillOrigin !== 'string') return
  while (!cancelled && typeof skillOffset === 'number' && nextOffset.value && nextOffset.value <= skillOffset
    && !error.value && !items.value.some(s => s.id === skillOrigin)) {
    const offset = nextOffset.value
    await load(offset)
    if (offset === nextOffset.value) break
  }
  await nextTick()
  if (!cancelled) directory.value?.focusRow(skillOrigin)
}, { immediate: true })

function editor(id: string, index = 0) {
  return {
    name: 'skill-editor', params: { id }, query: query.value,
    state: { skillOrigin: id, skillOffset: index },
  }
}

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
  <AiDirectory
    ref="directory"
    v-model="search"
    title="Skills"
    placeholder="Search by name or description"
    search-label="Search skills"
    :columns="['Revision', 'Flows', 'Updated']"
    :pending="pending"
    :error="error"
    :empty="!items.length"
    :filtered="!!search || archived"
    empty-message="Create a skill to share instructions and required tools across AI Agents."
    @clear="clear"
    @retry="restart"
  >
    <template #action>
      <Button as-child>
        <RouterLink :to="editor('new')"><Plus /> New skill</RouterLink>
      </Button>
    </template>
    <template #filters>
      <label class="flex items-center gap-2 text-sm">
        <input
          v-model="archived"
          type="checkbox"
          class="size-4 accent-primary focus-visible:ring-2"
        > Archived
      </label>
    </template>
    <TableRow
      v-for="(s, index) in items"
      :key="s.id"
      class="max-md:grid max-md:grid-cols-[minmax(0,1fr)_auto] max-md:py-2"
    >
      <TableCell class="whitespace-normal">
        <RouterLink
          :to="editor(s.id, index)"
          :data-resource-id="s.id"
          class="inline-flex items-center gap-1.5 rounded-sm font-medium wrap-anywhere text-primary-text hover:underline focus-visible:outline-2 focus-visible:outline-ring"
        >
          <FileText
            aria-hidden="true"
            class="size-4 shrink-0 text-muted-foreground"
          />
          {{ s.name }}
        </RouterLink>
        <p class="ms-5.5 max-w-lg text-xs wrap-anywhere text-muted-foreground">
          {{ s.description }}
        </p>
      </TableCell>
      <TableCell class="whitespace-normal max-md:col-start-1 max-md:py-0.5 max-md:ps-7.5">
        <span class="text-muted-foreground md:hidden">Revision: </span>
        {{ s.latest ? `v${s.latest}` : 'Draft' }}
        <span
          v-if="s.latest && s.changed"
          class="text-xs text-muted-foreground md:block"
        >Unpublished changes</span>
      </TableCell>
      <TableCell class="max-md:col-start-1 max-md:py-0.5 max-md:ps-7.5">
        {{ s.flows }} {{ s.flows === 1 ? 'flow' : 'flows' }}
      </TableCell>
      <TableCell class="text-muted-foreground max-md:col-start-1 max-md:py-0.5 max-md:ps-7.5">
        <span class="md:hidden">Updated: </span>
        <time :datetime="s.updatedAt">{{ formatTime(s.updatedAt) }}</time>
      </TableCell>
      <TableCell class="max-md:col-start-2 max-md:row-start-1">
        <FlowRowMenu
          toolbar
          :label="`Actions for skill ${s.name}`"
          :actions="[{ label: archived ? 'Restore' : 'Archive', icon: archived ? ArchiveRestore : Archive, disabled: busy, run: () => change(s.name) }]"
        />
      </TableCell>
    </TableRow>
    <template #footer>
      <Button
        v-if="nextOffset"
        class="mt-3"
        variant="outline"
        :disabled="pending"
        @click="load(nextOffset)"
      >
        Load more
      </Button>
    </template>
  </AiDirectory>
</template>
