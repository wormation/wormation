<script setup lang="ts">
import { Search } from '@lucide/vue'
import { PopoverContent, PopoverPortal, PopoverRoot } from 'reka-ui'
import { computed, nextTick, ref, watch } from 'vue'

import type { NodeType } from '@/gen/wormation/v1/flow_pb'

import NodeTypeItem from './NodeTypeItem.vue'
import { type MatchRange, type PortNeed, canProvide, groupByCategory, searchNodeTypes } from './nodeSearch'
import { recentNodeTypes } from './recentNodes'
import type { XY } from './quickAdd'

const props = defineProps<{
  types: NodeType[]
  /** Screen position the popup opens at; undefined keeps it closed. */
  anchor: XY | undefined
  need?: PortNeed
  busy?: boolean
  title?: string
  hint?: string
}>()
const emit = defineEmits<{ pick: [type: string]; close: [restoreFocus: boolean] }>()

const search = ref('')
const active = ref(0)
const list = ref<HTMLElement>()
const query = computed(() => search.value.trim())

type Row = { kind: 'heading'; label: string; key: string } | { kind: 'item'; type: NodeType; ranges: MatchRange[]; key: string; index: number }
const rows = computed<Row[]>(() => {
  const rows: Row[] = []
  let index = 0
  const item = (type: NodeType, ranges: MatchRange[], key: string) => rows.push({ kind: 'item', type, ranges, key, index: index++ })
  if (query.value) {
    for (const m of searchNodeTypes(props.types, query.value, props.need).slice(0, 50)) item(m.type, m.ranges, m.type.type)
    return rows
  }
  const byType = new Map(props.types.map((t) => [t.type, t]))
  const recent = recentNodeTypes.value.flatMap((t) => byType.get(t) ?? []).filter((t) => canProvide(t, props.need))
  if (recent.length) {
    rows.push({ kind: 'heading', label: 'Recently used', key: 'h:recent' })
    for (const t of recent) item(t, [], `recent:${t.type}`)
  }
  for (const group of groupByCategory(searchNodeTypes(props.types, '', props.need))) {
    rows.push({ kind: 'heading', label: group.category, key: `h:${group.category}` })
    for (const m of group.items) item(m.type, [], m.type.type)
  }
  return rows
})
const items = computed(() => rows.value.filter((r) => r.kind === 'item'))

watch(() => props.anchor, (anchor) => {
  if (!anchor) return
  search.value = ''
  active.value = 0
})
watch(query, () => { active.value = 0 })

const reference = computed(() => {
  const anchor = props.anchor
  return anchor ? { getBoundingClientRect: () => new DOMRect(anchor.x, anchor.y) } : undefined
})

function onKey(event: KeyboardEvent) {
  const count = items.value.length
  if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
    event.preventDefault()
    if (!count) return
    active.value = (active.value + (event.key === 'ArrowDown' ? 1 : -1) + count) % count
    void nextTick(() => list.value?.querySelector('[data-active="true"]')?.scrollIntoView({ block: 'nearest' }))
  } else if (event.key === 'Enter') {
    event.preventDefault()
    const row = items.value[active.value]
    if (row && !props.busy) emit('pick', row.type.type)
  }
}
</script>

<template>
  <PopoverRoot
    :open="!!anchor"
    @update:open="!$event && emit('close', false)"
  >
    <PopoverPortal>
      <PopoverContent
        :reference="reference"
        side="right"
        align="start"
        :side-offset="6"
        :collision-padding="12"
        avoid-collisions
        class="quick-add z-50 w-80 rounded-lg border bg-popover text-popover-foreground shadow-lg"
        :aria-label="title || 'Add a node'"
        @escape-key-down="emit('close', true)"
      >
        <div
          v-if="title"
          class="px-3 pt-3 text-sm"
        >
          <h3 class="truncate font-medium">
            {{ title }}
          </h3>
          <p class="text-xs text-muted-foreground">
            {{ hint }}
          </p>
        </div>
        <div class="relative border-b p-2">
          <Search class="pointer-events-none absolute top-1/2 left-4 size-4 -translate-y-1/2 text-muted-foreground" />
          <input
            v-model="search"
            class="h-8 w-full rounded-md bg-transparent pr-2 pl-8 text-sm outline-none placeholder:text-muted-foreground"
            placeholder="Search nodes…"
            aria-label="Search nodes"
            role="combobox"
            aria-expanded="true"
            aria-controls="quick-add-list"
            autocomplete="off"
            spellcheck="false"
            @keydown="onKey"
          >
        </div>
        <p
          v-if="busy"
          role="status"
          class="px-3 py-1.5 text-sm text-muted-foreground"
        >
          Checking node ports…
        </p>
        <div
          id="quick-add-list"
          ref="list"
          role="listbox"
          class="grid max-h-80 gap-0.5 overflow-auto p-1.5"
        >
          <template
            v-for="row in rows"
            :key="row.key"
          >
            <h4
              v-if="row.kind === 'heading'"
              class="px-1.5 pt-1.5 pb-0.5 text-[0.7rem] font-semibold tracking-wide text-muted-foreground uppercase"
            >
              {{ row.label }}
            </h4>
            <button
              v-else
              type="button"
              role="option"
              tabindex="-1"
              :disabled="busy"
              class="rounded-lg text-left"
              :title="row.type.description || undefined"
              :aria-selected="row.index === active"
              :data-active="row.index === active"
              @pointerenter="active = row.index"
              @click="emit('pick', row.type.type)"
            >
              <NodeTypeItem
                :type="row.type"
                :ranges="row.ranges"
                :active="row.index === active"
              />
            </button>
          </template>
          <p
            v-if="!items.length"
            class="p-2 text-sm text-muted-foreground"
          >
            {{ query ? `No nodes match “${query}”.` : 'No node can be connected here.' }}
          </p>
        </div>
      </PopoverContent>
    </PopoverPortal>
  </PopoverRoot>
</template>
