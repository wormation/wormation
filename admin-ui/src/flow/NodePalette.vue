<script setup lang="ts">
import { ChevronRight, History, PanelLeftClose, PanelLeftOpen, Search, X } from '@lucide/vue'
import { useStorage } from '@vueuse/core'
import {
  CollapsibleContent,
  CollapsibleRoot,
  CollapsibleTrigger,
  PopoverContent,
  PopoverPortal,
  PopoverRoot,
  PopoverTrigger,
  TooltipContent,
  TooltipPortal,
  TooltipProvider,
  TooltipRoot,
  TooltipTrigger,
} from 'reka-ui'
import { computed, nextTick, ref, useId, watch } from 'vue'

import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import type { NodeType } from '@/gen/wormation/v1/flow_pb'

import NodeTypeItem from './NodeTypeItem.vue'
import PaletteNodeList from './PaletteNodeList.vue'
import PanelResizeHandle from './PanelResizeHandle.vue'
import { categoryStyle } from './nodeCategories'
import { type MatchRange, canProvide, groupByCategory, searchNodeTypes } from './nodeSearch'
import { type PaletteSection, paletteSections } from './pluginGroups'
import { recentNodeTypes } from './recentNodes'
import { DRAG_TYPE } from './schema'

const props = defineProps<{ types: NodeType[]; hasTrigger: boolean; legacy?: NodeType[] }>()
const emit = defineEmits<{ add: [type: string] }>()

const collapsed = useStorage('rustmation.palette.collapsed', false)
const MIN_WIDTH = 200
const MAX_WIDTH = 480
const DEFAULT_WIDTH = 264
const width = useStorage('rustmation.palette.width', DEFAULT_WIDTH)
const panelWidth = computed(() => Number.isFinite(width.value)
  ? Math.round(Math.min(MAX_WIDTH, Math.max(MIN_WIDTH, width.value)))
  : DEFAULT_WIDTH)
const panelId = useId()
// Sections start collapsed; only the ones a user opened are remembered.
const openSections = useStorage<string[]>('rustmation.palette.openSections', [])
// Plugin groups that a user opened, as `<category>/<package>`.
const openPackages = useStorage<string[]>('rustmation.palette.openPackages', [])
// Kept apart from openSections, which cannot tell a closed section from an untouched one.
const recentOpen = useStorage('rustmation.palette.recentOpen', true)
const search = ref('')
const searchInput = ref<InstanceType<typeof Input>>()
const list = ref<HTMLElement>()
const active = ref(-1)
const railOpen = ref<string>()

const query = computed(() => search.value.trim())
const typeMap = computed(() => new Map(props.types.map((t) => [t.type, t])))
const groups = computed<PaletteSection[]>(() => {
  const all = paletteSections(groupByCategory(searchNodeTypes(props.types, '')), props.types)
  if (props.hasTrigger) return all
  // Without a trigger the flow cannot run: offer triggers first.
  return [...all.filter((g) => g.category === 'Triggers'), ...all.filter((g) => g.category !== 'Triggers')]
})
const results = computed(() => (query.value ? searchNodeTypes(props.types, query.value) : []))
const recent = computed(() => recentNodeTypes.value.flatMap((t) => typeMap.value.get(t) ?? [])
  .filter((type) => canProvide(type, undefined)))

type Entry = { type: NodeType; ranges?: MatchRange[]; key: string }
/** Items in display order, for arrow-key navigation. */
const visible = computed<Entry[]>(() => {
  if (query.value) return results.value.map((m) => ({ type: m.type, ranges: m.ranges, key: `r:${m.type.type}` }))
  return [
    ...(recentOpen.value ? recent.value.map((type) => ({ type, key: `recent:${type.type}` })) : []),
    ...groups.value.flatMap((g) => isOpen(g.category) ? g.rows.flatMap((row) => {
      if (row.kind === 'node') return [row.match]
      return isPackageOpen(g.category, row.id) ? row.items.map(({ match }) => match) : []
    }).map(({ type }) => ({ type, key: `${g.category}:${type.type}` })) : []),
  ]
})
const indexOf = (key: string) => visible.value.findIndex((e) => e.key === key)
/** The highlighted node type if the highlight is in this category. */
function activeIn(category: string) {
  const entry = visible.value[active.value]
  return entry?.key === `${category}:${entry?.type.type}` ? entry.type.type : undefined
}

watch(query, (q) => { active.value = q ? 0 : -1 })

function isOpen(category: string) {
  return openSections.value.includes(category)
}

function setOpen(category: string, open: boolean) {
  openSections.value = open
    ? [...openSections.value.filter((c) => c !== category), category]
    : openSections.value.filter((c) => c !== category)
  // The rows below shift, so the old index would point at another node.
  active.value = -1
}

function isPackageOpen(category: string, id: string) {
  return openPackages.value.includes(`${category}/${id}`)
}

function setPackageOpen(category: string, id: string, open: boolean) {
  const others = openPackages.value.filter((key) => key !== `${category}/${id}`)
  openPackages.value = open ? [...others, `${category}/${id}`] : others
  active.value = -1
}

function setRecentOpen(open: boolean) {
  recentOpen.value = open
  active.value = -1
}

function add(type: string) {
  emit('add', type)
  railOpen.value = undefined
}

function dragStart(event: DragEvent, type: NodeType) {
  const transfer = event.dataTransfer
  if (!transfer) return
  transfer.setData(DRAG_TYPE, type.type)
  transfer.effectAllowed = 'move'
  // A compact card instead of the browser's screenshot of the whole row.
  const card = document.createElement('div')
  card.className = 'canvas-node-colors'
  card.textContent = type.displayName
  Object.assign(card.style, {
    position: 'fixed',
    top: '-1000px',
    padding: '6px 10px',
    border: `2px solid var(--canvas-node-border, ${categoryStyle(type.category).accent})`,
    borderRadius: '10px',
    background: 'var(--card)',
    color: 'var(--foreground)',
    font: '600 13px system-ui, sans-serif',
    boxShadow: '0 4px 12px rgb(0 0 0 / 18%)',
  })
  document.body.appendChild(card)
  transfer.setDragImage(card, 16, 16)
  setTimeout(() => card.remove())
  railOpen.value = undefined
}

function onSearchKey(event: KeyboardEvent) {
  const count = visible.value.length
  if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
    event.preventDefault()
    if (!count) return
    const step = event.key === 'ArrowDown' ? 1 : -1
    active.value = active.value < 0 ? (step > 0 ? 0 : count - 1) : (active.value + step + count) % count
    void nextTick(() => list.value?.querySelector('[data-active="true"]')?.scrollIntoView({ block: 'nearest' }))
  } else if (event.key === 'Enter') {
    const entry = visible.value[Math.max(active.value, 0)]
    if (entry && (query.value || active.value >= 0)) {
      event.preventDefault()
      add(entry.type.type)
    }
  } else if (event.key === 'Escape') {
    event.preventDefault()
    if (search.value) search.value = ''
    else (event.target as HTMLElement).blur()
  }
}

function searchElement() {
  const el = searchInput.value?.$el as HTMLElement | undefined
  return el instanceof HTMLInputElement ? el : el?.querySelector('input') ?? undefined
}

async function focusSearch() {
  collapsed.value = false
  await nextTick()
  searchElement()?.focus()
  searchElement()?.select()
}

function toggle() {
  collapsed.value = !collapsed.value
}

defineExpose({ focusSearch, toggle })
</script>

<template>
  <TooltipProvider :delay-duration="500">
    <aside
      v-if="collapsed"
      class="rail"
      aria-label="Nodes"
    >
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label="Expand node palette"
        title="Expand node palette (Ctrl/⌘+B)"
        @click="collapsed = false"
      >
        <PanelLeftOpen />
      </Button>
      <Button
        variant="ghost"
        size="icon-sm"
        aria-label="Search nodes"
        title="Search nodes (/)"
        @click="focusSearch"
      >
        <Search />
      </Button>
      <hr>
      <PopoverRoot
        v-for="group in groups"
        :key="group.category"
        :open="railOpen === group.category"
        @update:open="railOpen = $event ? group.category : undefined"
      >
        <PopoverTrigger as-child>
          <Button
            variant="ghost"
            size="icon-sm"
            class="rail-category"
            :style="{ '--cat': categoryStyle(group.category).accent }"
            :aria-label="group.category"
            :title="group.category"
          >
            <component :is="categoryStyle(group.category).icon" />
          </Button>
        </PopoverTrigger>
        <PopoverPortal>
          <PopoverContent
            side="right"
            align="start"
            :side-offset="8"
            :collision-padding="8"
            class="z-50 grid max-h-[70vh] w-72 gap-0.5 overflow-auto rounded-md border bg-popover p-1.5 text-popover-foreground shadow-md"
          >
            <h4 class="section-title px-1.5 pb-1">
              {{ group.category }}
            </h4>
            <PaletteNodeList
              :category="group.category"
              :rows="group.rows"
              :is-open="id => isPackageOpen(group.category, id)"
              @add="add"
              @drag-node="dragStart"
              @toggle="(id, open) => setPackageOpen(group.category, id, open)"
            />
          </PopoverContent>
        </PopoverPortal>
      </PopoverRoot>
    </aside>

    <aside
      v-else
      :id="panelId"
      class="palette"
      :style="{ width: `${panelWidth}px` }"
      aria-label="Nodes"
    >
      <PanelResizeHandle
        side="right"
        aria-label="Resize node palette"
        :aria-controls="panelId"
        :width="panelWidth"
        :min-width="MIN_WIDTH"
        :max-width="MAX_WIDTH"
        @resize="width = $event"
        @reset="width = DEFAULT_WIDTH"
      />
      <header class="head">
        <div class="flex items-center justify-between">
          <h3 class="text-sm font-semibold">
            Nodes
          </h3>
          <Button
            variant="ghost"
            size="icon-sm"
            aria-label="Collapse node palette"
            title="Collapse node palette (Ctrl/⌘+B)"
            @click="collapsed = true"
          >
            <PanelLeftClose />
          </Button>
        </div>
        <div class="relative">
          <Search class="pointer-events-none absolute top-1/2 left-2.5 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            ref="searchInput"
            v-model="search"
            placeholder="Search nodes  /"
            aria-label="Search nodes"
            class="h-8 pr-8 pl-8"
            @keydown="onSearchKey"
          />
          <button
            v-if="search"
            type="button"
            class="absolute top-1/2 right-2 -translate-y-1/2 text-muted-foreground hover:text-foreground"
            aria-label="Clear search"
            @click="search = ''"
          >
            <X class="size-4" />
          </button>
        </div>
      </header>

      <div
        ref="list"
        class="list"
      >
        <template v-if="query">
          <p
            v-for="match in searchNodeTypes(legacy ?? [], query)"
            :key="match.type.type"
            class="p-3 text-xs"
          >
            Install and enable wormation/plugin-{{ match.type.replacement.split('.')[1] }} in
            <RouterLink
              class="underline"
              :to="{ name: 'plugins' }"
            >Marketplace</RouterLink>
            to add {{ match.type.displayName }}.
          </p>
          <p
            v-if="!results.length"
            class="empty"
          >
            No nodes match “{{ query }}”.
            <Button
              variant="link"
              size="sm"
              class="h-auto p-0"
              @click="search = ''"
            >
              Clear search
            </Button>
          </p>
          <TooltipRoot
            v-for="m in results"
            :key="m.type.type"
          >
            <TooltipTrigger as-child>
              <button
                type="button"
                class="palette-item"
                draggable="true"
                :data-active="indexOf(`r:${m.type.type}`) === active"
                @dragstart="dragStart($event, m.type)"
                @click="add(m.type.type)"
              >
                <NodeTypeItem
                  :type="m.type"
                  :ranges="m.ranges"
                  :active="indexOf(`r:${m.type.type}`) === active"
                />
              </button>
            </TooltipTrigger>
            <TooltipPortal>
              <TooltipContent
                side="right"
                :side-offset="8"
                class="node-tooltip"
              >
                <p>{{ m.type.description || m.type.displayName }}</p>
                <code>{{ m.type.type }}</code>
              </TooltipContent>
            </TooltipPortal>
          </TooltipRoot>
        </template>

        <template v-else>
          <p
            v-if="!hasTrigger"
            class="hint"
          >
            Start with a trigger: it decides when the flow runs.
          </p>
          <CollapsibleRoot
            v-if="recent.length"
            :open="recentOpen"
            as="section"
            @update:open="setRecentOpen"
          >
            <CollapsibleTrigger
              class="section-toggle"
              :style="{ '--cat': 'var(--muted-foreground)' }"
            >
              <ChevronRight class="chevron size-3.5" />
              <span class="section-icon">
                <History />
              </span>
              <span class="section-label">Recently used</span>
              <span class="count">{{ recent.length }}</span>
            </CollapsibleTrigger>
            <CollapsibleContent class="grid grid-cols-1 gap-0.5 pt-1 pl-3">
              <button
                v-for="type in recent"
                :key="`recent:${type.type}`"
                type="button"
                class="palette-item"
                draggable="true"
                :title="type.description"
                :data-active="indexOf(`recent:${type.type}`) === active"
                @dragstart="dragStart($event, type)"
                @click="add(type.type)"
              >
                <NodeTypeItem
                  :type="type"
                  :active="indexOf(`recent:${type.type}`) === active"
                />
              </button>
            </CollapsibleContent>
          </CollapsibleRoot>
          <CollapsibleRoot
            v-for="group in groups"
            :key="group.category"
            :open="isOpen(group.category)"
            as="section"
            @update:open="setOpen(group.category, $event)"
          >
            <CollapsibleTrigger
              class="section-toggle"
              :style="{ '--cat': categoryStyle(group.category).accent }"
            >
              <ChevronRight class="chevron size-3.5" />
              <span class="section-icon">
                <component :is="categoryStyle(group.category).icon" />
              </span>
              <span class="section-label">{{ group.category }}</span>
              <span class="count">{{ group.count }}</span>
            </CollapsibleTrigger>
            <CollapsibleContent class="grid grid-cols-1 gap-0.5 pt-1 pl-3">
              <PaletteNodeList
                :category="group.category"
                :rows="group.rows"
                :active="activeIn(group.category)"
                :is-open="id => isPackageOpen(group.category, id)"
                @add="add"
                @drag-node="dragStart"
                @toggle="(id, open) => setPackageOpen(group.category, id, open)"
              />
            </CollapsibleContent>
          </CollapsibleRoot>
        </template>
      </div>

      <p class="footer">
        Drag onto the canvas, click to add, or drag from a node’s output into empty space.
      </p>
    </aside>
  </TooltipProvider>
</template>

<style scoped>
.palette {
  position: relative;
  display: flex;
  flex-direction: column;
  flex: none;
  min-height: 0;
  border-right: 1px solid var(--border);
  background: color-mix(in srgb, var(--muted) 35%, var(--background));
}
.head {
  display: grid;
  gap: 0.5rem;
  padding: 0.6rem 0.75rem 0.6rem;
  border-bottom: 1px solid var(--border);
}
.list {
  display: grid;
  /* Long descriptions truncate instead of widening the sections past the panel. */
  grid-template-columns: minmax(0, 1fr);
  flex: 1;
  align-content: start;
  gap: 0.6rem;
  min-height: 0;
  padding: 0.6rem 0.5rem;
  overflow: auto;
}
.section-title {
  margin: 0;
  color: var(--muted-foreground);
  font-size: 0.7rem;
  font-weight: 600;
  letter-spacing: 0.05em;
  text-transform: uppercase;
}
.section-label {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  color: var(--foreground);
  font-size: 0.82rem;
  font-weight: 600;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.section-toggle {
  text-align: left;
  display: flex;
  align-items: center;
  gap: 0.45rem;
  width: 100%;
  padding: 0.3rem 0.35rem;
  border-radius: 6px;
  background: none;
  color: var(--muted-foreground);
  cursor: pointer;
}
.section-toggle:hover {
  background: var(--accent);
}
.section-toggle:focus-visible {
  outline: 2px solid var(--ring);
}
.chevron {
  transition: transform 120ms ease;
}
.section-toggle[data-state='open'] .chevron {
  transform: rotate(90deg);
}
.section-icon {
  display: grid;
  place-items: center;
  width: 1.4rem;
  height: 1.4rem;
  border-radius: 6px;
  background: color-mix(in srgb, var(--cat) 16%, transparent);
  color: var(--cat);
}
.section-icon svg {
  width: 0.85rem;
  height: 0.85rem;
}
.count {
  padding: 0 0.35rem;
  border-radius: 999px;
  background: var(--muted);
  font-size: 0.7rem;
  font-variant-numeric: tabular-nums;
}
.hint {
  margin: 0;
  padding: 0.5rem 0.6rem;
  border-radius: 8px;
  background: color-mix(in srgb, var(--node-cat-trigger) 12%, transparent);
  font-size: 0.75rem;
}
.empty {
  display: grid;
  justify-items: start;
  gap: 0.25rem;
  margin: 0;
  padding: 0.5rem;
  color: var(--muted-foreground);
  font-size: 0.8rem;
}
.footer {
  margin: 0;
  padding: 0.5rem 0.75rem;
  border-top: 1px solid var(--border);
  color: var(--muted-foreground);
  font-size: 0.72rem;
  line-height: 1.35;
}
.rail {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 0.25rem;
  width: 48px;
  padding: 0.5rem 0;
  overflow: auto;
  border-right: 1px solid var(--border);
  background: color-mix(in srgb, var(--muted) 35%, var(--background));
}
.rail hr {
  width: 24px;
  margin: 0.25rem 0;
  border: 0;
  border-top: 1px solid var(--border);
}
.rail-category {
  color: var(--cat);
}
/* Global: the rows of a category are in PaletteNodeList. */
:global(.palette-item) {
  display: block;
  width: 100%;
  padding: 0;
  border: 0;
  border-radius: 8px;
  background: none;
  color: inherit;
  font: inherit;
  cursor: grab;
}
:global(.palette-item:hover .node-type-item) {
  border-color: var(--border);
  background: var(--card);
}
:global(.palette-item:focus-visible) {
  outline: 2px solid var(--ring);
  outline-offset: -2px;
}
:global(.node-tooltip) {
  z-index: 50;
  max-width: 18rem;
  padding: 0.4rem 0.6rem;
  border: 1px solid var(--border);
  border-radius: 6px;
  background: var(--popover);
  color: var(--popover-foreground);
  font-size: 0.75rem;
  line-height: 1.35;
  box-shadow: 0 4px 12px rgb(0 0 0 / 12%);
}
:global(.node-tooltip p) {
  margin: 0 0 0.25rem;
}
:global(.node-tooltip code) {
  color: var(--muted-foreground);
  font-size: 0.7rem;
}
</style>
