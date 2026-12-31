<script setup lang="ts">
import { computed, shallowRef, useTemplateRef, watch } from 'vue'
import { onBeforeRouteLeave, onBeforeRouteUpdate, useRoute, useRouter } from 'vue-router'
import { credentialClient } from '@/api/client'
import AiBreadcrumbs from '@/components/ai/AiBreadcrumbs.vue'
import SkillEditor from '@/components/ai/SkillEditor.vue'
import { folderSelection, folderTrail } from '@/flow/listViewState'
import type { AgentSkillFolder } from '@/gen/wormation/v1/credential_pb'
import { useAuthStore } from '@/stores/auth'

const props = defineProps<{ id: string }>()
const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
const editor = useTemplateRef<InstanceType<typeof SkillEditor>>('editor')
const upload = computed(() => props.id === 'new' && router.options.history.state.uploadSkill === true)
const leave = () => editor.value?.canLeave() ?? true
auth.registerTenantLeave(() => !!editor.value?.dirty, leave)
onBeforeRouteLeave(leave)
onBeforeRouteUpdate(leave)

const folders = shallowRef(new Map<string, AgentSkillFolder>())
watch(() => auth.user?.tenantId, async (_, __, onCleanup) => {
  const request = new AbortController()
  onCleanup(() => request.abort())
  folders.value = new Map()
  try {
    const result = await credentialClient.listAgentSkillFolders({}, { signal: request.signal })
    if (!request.signal.aborted) folders.value = new Map(result.folders.map(f => [f.id, f]))
  } catch {
    // The trail still links to the list without folders.
  }
}, { immediate: true })

// The folder the list was showing. Flat list ignores it.
const origin = computed(() => route.query.view === 'flat' ? '' : folderSelection(route.query.folder).id)

/** Restores the filters and position of the list when it leads back to where the skill was opened. */
function listLocation(folder = '') {
  const { skillOrigin, skillOffset } = router.options.history.state
  const { q, archived, view, subfolders } = route.query
  return {
    name: 'skills',
    query: folder === origin.value
      ? { q, archived, view, folder: folder || undefined, subfolders }
      : { folder: folder || undefined },
    state: { skillOrigin: skillOrigin ?? (props.id === 'new' ? '' : props.id), skillOffset: skillOffset ?? 0 },
  }
}
const trail = computed(() => (folderTrail(editor.value?.folderId ?? '', folders.value) ?? [])
  .map(({ id, name }) => ({ id, name, to: listLocation(id) })))
</script>

<template>
  <section>
    <AiBreadcrumbs
      list="Skills"
      :to="listLocation()"
      :folders="trail"
      :current="editor?.title ?? (id === 'new' ? 'New skill' : 'Loading skill…')"
    />
    <SkillEditor
      :id="id"
      :key="`${auth.user?.tenantId}:${id}`"
      ref="editor"
      :folder="origin"
      :destination="trail.map(f => f.name).join(' › ') || (origin ? 'Selected folder' : 'Unfiled')"
      :upload="upload"
      class="p-5"
      @cancel-upload="router.back()"
      @created="router.replace({ name: 'skill-editor', params: { id: $event }, query: route.query })"
    />
  </section>
</template>
