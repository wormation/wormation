<script setup lang="ts">
import { ExternalLink, Mail, Phone } from '@lucide/vue'
import { computed } from 'vue'
import { contactAction, Kind } from './values'

const props = defineProps<{ kind?: Kind; text: string }>()
const action = computed(() => contactAction(props.kind, props.text))
</script>

<template>
  <a
    v-if="action"
    :href="action.href"
    :target="action.target"
    rel="noopener noreferrer"
    :title="action.label"
    :aria-label="action.label"
    class="absolute end-1 top-1 flex size-7 items-center justify-center rounded-sm text-primary-text hover:bg-primary/10 focus-visible:outline-ring"
  >
    <component
      :is="kind === Kind.EMAIL ? Mail : kind === Kind.PHONE ? Phone : ExternalLink"
      class="size-3.5"
      aria-hidden="true"
    />
  </a>
</template>
