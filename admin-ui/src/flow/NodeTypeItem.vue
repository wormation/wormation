<script setup lang="ts">
import { computed } from 'vue'

import type { NodeType } from '@/gen/wormation/v1/flow_pb'

import NodeRowLayout from './NodeRowLayout.vue'
import { categoryStyle } from './nodeCategories'
import { type MatchRange, highlightParts } from './nodeSearch'

const props = defineProps<{
  type: NodeType
  ranges?: MatchRange[]
  active?: boolean
  /** Short name inside a plugin group, whose header shows the plugin and its Dev badge. */
  label?: string
}>()
const parts = computed(() => props.label
  ? [{ text: props.label, match: false }]
  : highlightParts(props.type.displayName, props.ranges ?? []))
const accent = computed(() => categoryStyle(props.type.category).accent)
</script>

<template>
  <NodeRowLayout
    :icon="type.icon"
    :glyph="type.customIcon"
    :accent="accent"
    :description="type.description"
    :active="active"
  >
    <template
      v-for="(part, i) in parts"
      :key="i"
    >
      <mark v-if="part.match">{{ part.text }}</mark>
      <template v-else>
        {{ part.text }}
      </template>
    </template>
    <template #badges>
      <span
        v-if="type.trigger"
        class="badge"
      >Trigger</span>
      <span
        v-if="!label && type.type.startsWith('devlink.')"
        class="badge"
      >Dev</span>
    </template>
  </NodeRowLayout>
</template>

<style scoped>
mark {
  border-radius: 2px;
  background: color-mix(in srgb, var(--primary) 22%, transparent);
  color: inherit;
}
.badge {
  flex: none;
  padding: 0 0.3rem;
  border-radius: 4px;
  background: var(--muted);
  color: var(--muted-foreground);
  font-size: 0.65rem;
  font-weight: 600;
  line-height: 1.4;
  text-transform: uppercase;
}
</style>
