<script setup lang="ts">
import { CircleHelp } from '@lucide/vue'
import { computed } from 'vue'
import { useRoute } from 'vue-router'

import { Button } from '@/components/ui/button'
import { useAuthStore } from '@/stores/auth'

import { guideHref, opensGuideInPlace, type GuideDestination } from './topics'
import { useGuide } from './useGuide'

defineProps<{ iconOnly?: boolean }>()

const auth = useAuthStore()
const route = useRoute()
const guide = useGuide()
const destination = computed<GuideDestination | undefined>(() => {
  const topic = route.meta.help
  if (!topic) return
  return {
    topic,
    section: topic === 'library' && auth.editor && route.query.view === 'drafts' ? 'drafts' : undefined,
  }
})

function open(event: MouseEvent) {
  if (!destination.value || !opensGuideInPlace(event) || !(event.currentTarget instanceof HTMLElement)) return
  event.preventDefault()
  guide.open(destination.value, event.currentTarget)
}
</script>

<template>
  <Button
    v-if="destination"
    as="a"
    :href="guideHref(destination)"
    variant="ghost"
    :size="iconOnly ? 'icon-sm' : 'sm'"
    :aria-label="iconOnly ? 'Help' : undefined"
    :title="iconOnly ? 'Help' : undefined"
    aria-haspopup="dialog"
    @click="open"
  >
    <CircleHelp aria-hidden="true" />
    <template v-if="!iconOnly">
      Help
    </template>
  </Button>
</template>
