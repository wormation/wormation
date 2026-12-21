<script setup lang="ts">
import { computed } from 'vue'

import { InternalRatingGlyph, type InternalColumnSpec } from '@/gen/wormation/v1/table_pb'
import TableRatingMarks from '@/tables/TableRatingMarks.vue'
import { checkboxIcon, collectionEntries, controlValue, durationLabel, isCollection, Kind, selectOptions } from '@/tables/values'

const props = defineProps<{ spec?: InternalColumnSpec; encoded?: string; text: string }>()
const entries = computed(() => props.spec && props.encoded && isCollection(props.spec.kind) ? collectionEntries(props.spec, props.encoded) : [])
const presentation = computed(() => props.spec?.settings?.presentation)
const rating = computed(() => presentation.value?.case === 'rating' ? presentation.value.value : undefined)
const checkbox = computed(() => presentation.value?.case === 'checkbox' ? presentation.value.value : undefined)
const option = computed(() => props.spec?.kind === Kind.SINGLE_SELECT && props.encoded !== undefined
  ? selectOptions(props.spec).find(({ key }) => key === controlValue(props.encoded, Kind.SINGLE_SELECT)) : undefined)
</script>

<template>
  <template v-if="isCollection(spec?.kind)">
    <span
      v-if="encoded !== undefined && !entries.length"
      class="text-muted-foreground"
    >No selections</span>
    <span
      v-for="entry in entries"
      :key="entry.key"
      class="me-1 inline-flex items-center gap-1 rounded bg-muted px-1.5 py-0.5 text-xs"
    >
      <span
        v-if="entry.color"
        class="size-2 rounded-full"
        :style="{ backgroundColor: entry.color }"
      />
      {{ entry.label }}
    </span>
  </template>
  <span
    v-else-if="spec?.kind === Kind.RATING && encoded !== undefined"
    class="inline-flex items-center gap-1"
  >
    <TableRatingMarks
      :value="Number(encoded)"
      :max="rating?.max ?? 5"
      :glyph="rating?.glyph ?? InternalRatingGlyph.STAR"
      :color="rating?.color"
    />
    <span class="text-xs tabular-nums">{{ encoded }}/{{ rating?.max ?? 5 }}</span>
  </span>
  <span
    v-else-if="checkbox"
    class="inline-flex items-center gap-1.5"
  >
    <span
      class="grid size-4 place-items-center rounded-sm border"
      :class="{ 'border-dashed': encoded === undefined }"
      :style="{ color: checkbox.color }"
      aria-hidden="true"
    >
      <component
        :is="checkboxIcon(checkbox.glyph)"
        v-if="encoded === 'true'"
        class="size-3.5"
      />
    </span>
    <span>{{ text }}</span>
  </span>
  <span
    v-else-if="option || (spec?.kind === Kind.COLOR && encoded !== undefined)"
    class="inline-flex max-w-full items-center gap-1.5 align-middle"
  >
    <span
      v-if="option?.color || spec?.kind === Kind.COLOR"
      class="size-3.5 shrink-0 rounded-sm border"
      :style="{ backgroundColor: option?.color ?? text }"
      aria-hidden="true"
    />
    <span class="truncate">{{ option?.label ?? text }}</span>
    <span
      v-if="option?.archived"
      class="shrink-0 rounded-sm border px-1 text-[10px] text-muted-foreground"
    >Archived</span>
  </span>
  <template v-else-if="encoded !== undefined && spec?.kind === Kind.PERCENTAGE">
    {{ text }}%
  </template>
  <template v-else-if="encoded !== undefined && spec?.kind === Kind.DURATION">
    {{ durationLabel(text) }}
  </template>
  <template v-else>
    {{ text }}
  </template>
</template>
