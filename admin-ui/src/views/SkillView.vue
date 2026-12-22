<script setup lang="ts">
import { useTemplateRef } from 'vue'
import { onBeforeRouteLeave, onBeforeRouteUpdate, useRouter } from 'vue-router'
import SkillEditor from '@/components/ai/SkillEditor.vue'

defineProps<{ id: string }>()
const router = useRouter()
const editor = useTemplateRef('editor')
const leave = () => editor.value?.canLeave() ?? true
onBeforeRouteLeave(leave)
onBeforeRouteUpdate(leave)
</script>

<template>
  <section class="mx-auto max-w-6xl space-y-4 p-4 sm:p-6">
    <RouterLink
      class="text-sm underline"
      to="/ai/skills"
    >All skills</RouterLink>
    <SkillEditor
      :id="id"
      :key="id"
      ref="editor"
      @created="router.replace(`/ai/skills/${$event}`)"
    />
  </section>
</template>
