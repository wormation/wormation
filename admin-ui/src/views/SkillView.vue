<script setup lang="ts">
import { useTemplateRef } from 'vue'
import { onBeforeRouteLeave, onBeforeRouteUpdate, useRoute, useRouter } from 'vue-router'
import AiBreadcrumbs from '@/components/ai/AiBreadcrumbs.vue'
import SkillEditor from '@/components/ai/SkillEditor.vue'
import { useAuthStore } from '@/stores/auth'

defineProps<{ id: string }>()
const auth = useAuthStore()
const route = useRoute()
const router = useRouter()
const editor = useTemplateRef('editor')
const leave = () => editor.value?.canLeave() ?? true
auth.registerTenantLeave(() => !!editor.value?.dirty, leave)
onBeforeRouteLeave(leave)
onBeforeRouteUpdate(leave)

function listLocation() {
  const { skillOrigin, skillOffset } = router.options.history.state
  return {
    name: 'skills',
    query: { q: route.query.q, archived: route.query.archived },
    state: { skillOrigin: skillOrigin ?? '', skillOffset: skillOffset ?? 0 },
  }
}
</script>

<template>
  <section>
    <AiBreadcrumbs
      list="Skills"
      :to="listLocation()"
      :current="editor?.title ?? (id === 'new' ? 'New skill' : 'Loading skill…')"
    />
    <SkillEditor
      :id="id"
      :key="`${auth.user?.tenantId}:${id}`"
      ref="editor"
      class="mx-auto max-w-6xl p-4 sm:p-6"
      @created="router.replace({ name: 'skill-editor', params: { id: $event }, query: route.query })"
    />
  </section>
</template>
