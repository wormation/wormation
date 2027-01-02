<script setup lang="ts">
import { Clock, Ellipsis, GripVertical, Loader2, Pencil, Settings2 } from '@lucide/vue'
import { useElementSize } from '@vueuse/core'
import { PopoverContent, PopoverPortal, PopoverRoot, PopoverTrigger } from 'reka-ui'
import { computed, ref } from 'vue'
import { Button } from '@/components/ui/button'
import type { DashboardPanel } from '@/lib/dashboards'

const props = defineProps<{
  panel: DashboardPanel
  editing: boolean
  unfiltered?: boolean
  updating?: boolean
  hasActions: boolean
}>()
defineEmits<{ edit: [] }>()
const header = ref<HTMLElement>()
const actionsOpen = ref(false)
const { width } = useElementSize(header, undefined, { box: 'border-box' })
const narrow = computed(() => width.value > 0 && width.value < 270)
const showTimeLabel = computed(() => width.value >= (props.editing ? 420 : 290))
</script>

<template>
  <template v-if="panel.hide_header && !editing">
    <PopoverRoot
      v-if="hasActions"
      v-model:open="actionsOpen"
    >
      <PopoverTrigger as-child>
        <Button
          variant="ghost"
          size="icon"
          class="panel-menu absolute top-0.5 right-0.5 z-10 size-6 rounded-full bg-card/90 text-muted-foreground"
          :aria-label="`Panel actions: ${panel.title}`"
          title="Panel actions"
        >
          <Ellipsis class="size-4" />
        </Button>
      </PopoverTrigger>
      <PopoverPortal>
        <PopoverContent
          align="end"
          :side-offset="4"
          :collision-padding="8"
          aria-label="Panel actions"
          class="z-50 flex items-center gap-1 rounded-md border bg-popover p-1 text-popover-foreground shadow-md"
          @click="actionsOpen = false"
        >
          <span
            v-if="unfiltered"
            class="px-1 text-xs text-muted-foreground"
          >Not filtered by time</span>
          <slot />
        </PopoverContent>
      </PopoverPortal>
    </PopoverRoot>
    <span
      v-if="updating"
      class="sr-only"
      role="status"
    >Updating</span>
  </template>
  <div
    v-else
    ref="header"
    class="flex flex-col border-b"
    :class="narrow ? 'gap-1 px-1 py-1' : 'gap-2 px-3.5 py-2.5'"
  >
    <div
      class="flex items-start justify-between"
      :class="width > 0 && width < 150 ? 'flex-col' : 'gap-2'"
    >
      <div class="flex min-w-0 max-w-full items-start gap-1">
        <GripVertical
          v-if="editing && !narrow"
          class="mt-0.5 size-4 shrink-0 cursor-grab text-muted-foreground"
        />
        <div class="min-w-0">
          <h2
            class="truncate text-sm font-semibold"
            :title="panel.title"
          >
            {{ panel.title }}
          </h2>
          <p
            v-if="panel.description"
            class="truncate text-xs text-muted-foreground"
            :title="panel.description"
          >
            {{ panel.description }}
          </p>
        </div>
        <span
          v-if="unfiltered && !showTimeLabel"
          class="mt-1 shrink-0 text-muted-foreground"
          title="Not filtered by time"
        >
          <Clock class="size-3" />
          <span class="sr-only">Not filtered by time</span>
        </span>
      </div>
      <div
        class="flex max-w-full shrink-0 flex-wrap items-center gap-0.5"
        :class="{ 'tight-actions': width < 100 }"
      >
        <span
          v-if="unfiltered && showTimeLabel"
          class="rounded-full border px-2 py-0.5 text-[10px] text-muted-foreground"
        >Not filtered by time</span>
        <span
          v-if="updating"
          class="inline-flex items-center gap-1 text-[10px] text-muted-foreground"
          title="Updating"
        >
          <Loader2 class="size-3 animate-spin" /><span :class="{ 'sr-only': width < 480 }">Updating</span>
        </span>
        <template v-if="editing">
          <Button
            size="icon"
            variant="ghost"
            class="size-7"
            title="Edit panel"
            aria-label="Edit panel"
            @click="$emit('edit')"
          >
            <Pencil class="size-3.5" />
          </Button>
          <PopoverRoot v-if="narrow">
            <PopoverTrigger as-child>
              <Button
                size="icon"
                variant="ghost"
                class="size-7"
                title="Panel size and actions"
                aria-label="Panel size and actions"
              >
                <Settings2 class="size-3.5" />
              </Button>
            </PopoverTrigger>
            <PopoverPortal>
              <PopoverContent
                align="start"
                :side-offset="4"
                :collision-padding="8"
                aria-label="Panel size and actions"
                class="z-50 flex w-64 flex-col gap-3 rounded-md border bg-popover p-3 text-popover-foreground shadow-md"
              >
                <slot name="size" />
                <div class="flex items-center justify-between border-t pt-2">
                  <slot name="actions" />
                </div>
              </PopoverContent>
            </PopoverPortal>
          </PopoverRoot>
          <slot
            v-else
            name="actions"
          />
        </template>
        <slot v-else />
      </div>
    </div>
    <p
      v-if="editing && panel.kind !== 'rich_text' && panel.query.dimensions.some((d) => d.expression)"
      class="truncate font-mono text-[11px] text-muted-foreground"
      :title="panel.query.dimensions.map((d) => d.expression).filter(Boolean).join('\n')"
    >
      Grouped by {{ panel.query.dimensions.map((d) => d.expression).filter(Boolean).join(', ') }}
    </p>
    <slot
      v-if="editing && !narrow"
      name="size"
    />
  </div>
</template>

<style scoped>
@media (hover: hover) and (pointer: fine) {
  .panel-menu:not(:focus):not([data-state="open"]) {
    opacity: 0;
    pointer-events: none;
  }
  article:hover .panel-menu:not(:focus):not([data-state="open"]) {
    opacity: 1;
    pointer-events: auto;
  }
}

.tight-actions :deep(button) {
  width: 24px;
  height: 24px;
}
</style>
