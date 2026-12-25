<script setup lang="ts">
import NodeIcon from '@/components/NodeIcon.vue'
import type { IconGlyph } from '@/gen/wormation/v1/flow_pb'

// Shared by nodes and plugin groups, so their icons and names line up at every density.
defineProps<{ icon: string; glyph?: IconGlyph; accent: string; description?: string; active?: boolean }>()
</script>

<template>
  <span
    class="node-type-item"
    :class="{ active }"
    :style="{ '--cat': accent }"
  >
    <span class="tile">
      <NodeIcon
        :name="icon"
        :glyph="glyph"
        class="size-4"
      />
    </span>
    <span class="min-w-0 flex-1">
      <span class="flex items-center gap-1.5">
        <span class="name"><slot /></span>
        <slot name="badges" />
      </span>
      <span
        v-if="description"
        class="description"
      >{{ description }}</span>
    </span>
    <slot name="trailing" />
  </span>
</template>

<style scoped>
.node-type-item {
  display: flex;
  align-items: center;
  gap: 0.6rem;
  width: 100%;
  min-width: 0;
  padding: 0.4rem 0.5rem;
  border: 1px solid transparent;
  border-radius: 8px;
  text-align: left;
}
.node-type-item.active {
  border-color: var(--border);
  background: var(--accent);
}
.tile {
  display: grid;
  flex: none;
  place-items: center;
  width: 2rem;
  height: 2rem;
  border-radius: 8px;
  background: color-mix(in srgb, var(--cat) 16%, transparent);
  color: var(--cat);
}
.name {
  overflow: hidden;
  font-size: 0.85rem;
  font-weight: 500;
  line-height: 1.25;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.description {
  display: block;
  overflow: hidden;
  color: var(--muted-foreground);
  font-size: 0.75rem;
  line-height: 1.3;
  text-overflow: ellipsis;
  white-space: nowrap;
}
/* Set by the appearance store; the description stays available as a tooltip. */
[data-node-density='compact'] .node-type-item {
  gap: 0.45rem;
  min-height: 1.75rem;
  padding: 0.1rem 0.4rem;
  border-radius: 6px;
}
[data-node-density='compact'] .tile {
  width: 1.25rem;
  height: 1.25rem;
  border-radius: 5px;
}
[data-node-density='compact'] .tile :deep(svg) {
  width: 0.85rem;
  height: 0.85rem;
}
[data-node-density='compact'] .description {
  display: none;
}
</style>
