<script setup lang="ts">
import { ChevronRight } from '@lucide/vue'
import {
  CollapsibleContent,
  CollapsibleRoot,
  CollapsibleTrigger,
  TooltipContent,
  TooltipPortal,
  TooltipRoot,
  TooltipTrigger,
} from 'reka-ui'

import type { NodeType } from '@/gen/wormation/v1/flow_pb'

import NodeRowLayout from './NodeRowLayout.vue'
import NodeTypeItem from './NodeTypeItem.vue'
import { categoryStyle } from './nodeCategories'
import type { PaletteRow, PluginGroup } from './pluginGroups'

// The rows of one category. A plugin group renders its nodes with this component again.
defineProps<{
  category: string
  rows: PaletteRow[]
  /** Type of the node highlighted from the search field. */
  active?: string
  isOpen: (id: string) => boolean
  /** The rows belong to a plugin group, which already shows the plugin's name. */
  nested?: boolean
}>()
const emit = defineEmits<{
  add: [type: string]
  dragNode: [event: DragEvent, type: NodeType]
  toggle: [id: string, open: boolean]
}>()

/** Hints at what a closed group contains. */
function preview(group: PluginGroup) {
  return group.items.map(({ label }) => label).filter((label) => label !== group.label).join(', ')
}
</script>

<template>
  <template
    v-for="row in rows"
    :key="row.kind === 'plugin' ? row.id : row.match.type.type"
  >
    <CollapsibleRoot
      v-if="row.kind === 'plugin'"
      :open="isOpen(row.id)"
      @update:open="emit('toggle', row.id, $event)"
    >
      <CollapsibleTrigger
        class="plugin-toggle"
        :title="row.version ? `${row.label} · ${row.version}` : row.label"
        :aria-label="`${row.label}, ${row.items.length} nodes`"
      >
        <NodeRowLayout
          :icon="row.icon"
          :glyph="row.glyph"
          :accent="categoryStyle(category).accent"
          :description="preview(row)"
        >
          {{ row.label }}
          <template #badges>
            <span
              v-if="row.dev"
              class="dev"
            >Dev</span>
          </template>
          <template #trailing>
            <span class="count">{{ row.items.length }}</span>
            <ChevronRight class="chevron size-3.5" />
          </template>
        </NodeRowLayout>
      </CollapsibleTrigger>
      <CollapsibleContent class="plugin-nodes">
        <PaletteNodeList
          nested
          :category="category"
          :rows="row.items.map(({ match, label }) => ({ kind: 'node', label, match }))"
          :active="active"
          :is-open="isOpen"
          @add="emit('add', $event)"
          @drag-node="(event, type) => emit('dragNode', event, type)"
        />
      </CollapsibleContent>
    </CollapsibleRoot>
    <TooltipRoot v-else>
      <TooltipTrigger as-child>
        <button
          type="button"
          class="palette-item"
          draggable="true"
          :aria-label="nested ? row.match.type.displayName : undefined"
          :aria-description="nested ? row.match.type.description || undefined : undefined"
          :data-active="row.match.type.type === active"
          @dragstart="emit('dragNode', $event, row.match.type)"
          @click="emit('add', row.match.type.type)"
        >
          <NodeTypeItem
            :type="row.match.type"
            :label="nested ? row.label : undefined"
            :active="row.match.type.type === active"
          />
        </button>
      </TooltipTrigger>
      <TooltipPortal>
        <TooltipContent
          side="right"
          :side-offset="8"
          class="node-tooltip"
        >
          <p v-if="nested">
            <strong>{{ row.match.type.displayName }}</strong>
          </p>
          <p v-if="!nested || row.match.type.description">
            {{ row.match.type.description || row.match.type.displayName }}
          </p>
          <code>{{ row.match.type.type }}</code>
        </TooltipContent>
      </TooltipPortal>
    </TooltipRoot>
  </template>
</template>

<style scoped>
.plugin-toggle {
  display: block;
  width: 100%;
  border-radius: 8px;
  cursor: pointer;
}
.plugin-toggle:hover :deep(.node-type-item) {
  background: var(--accent);
}
.plugin-toggle:focus-visible {
  outline: 2px solid var(--ring);
  outline-offset: -2px;
}
.chevron {
  flex: none;
  color: var(--muted-foreground);
  transition: transform 120ms ease;
}
.plugin-toggle[data-state='open'] .chevron {
  transform: rotate(90deg);
}
/* The guide line runs down from the center of the plugin's icon. */
.plugin-nodes {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: 0.125rem;
  margin: 0.125rem 0 0.25rem calc(1.5rem + 1px);
  padding-left: 0.25rem;
  border-left: 1px solid var(--border);
}
[data-node-density='compact'] .plugin-nodes {
  margin-left: calc(1.025rem + 1px);
}
.dev,
.count {
  flex: none;
  background: var(--muted);
  color: var(--muted-foreground);
}
.dev {
  padding: 0 0.3rem;
  border-radius: 4px;
  font-size: 0.65rem;
  font-weight: 600;
  line-height: 1.4;
  text-transform: uppercase;
}
.count {
  padding: 0 0.35rem;
  border-radius: 999px;
  font-size: 0.7rem;
  font-variant-numeric: tabular-nums;
}
@media (prefers-reduced-motion: reduce) {
  .chevron {
    transition: none;
  }
}
</style>
