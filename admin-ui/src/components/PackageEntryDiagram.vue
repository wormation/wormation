<script setup lang="ts">
import { computed, ref } from 'vue'

import DataTypeBadge from '@/components/DataTypeBadge.vue'
import { readResultSchema } from '@/flow/fields/resultSchema'
import { inputFieldTypes, readInputSchema } from '@/flow/fields/subflowInputSchema'
import type { PackageEntryContract } from '@/gen/wormation/v1/flow_package_pb'

const props = defineProps<{ entry: PackageEntryContract }>()
const visibleFields = 8
const expanded = ref<Record<string, boolean>>({})

function readFields(schema: string) {
  const input = readInputSchema(schema)
  // Input schemas allow length limits, result schemas allow choices and nested fields.
  const result = 'fields' in input ? input : readResultSchema(schema)
  return 'fields' in result ? result.fields : undefined
}

const sides = computed(() => [
  { key: 'input', label: 'Input', schema: props.entry.inputSchemaJson },
  { key: 'output', label: 'Output', schema: props.entry.outputSchemaJson },
].map((side) => {
  const fields = readFields(side.schema)
  const shown = expanded.value[side.key] ? fields : fields?.slice(0, visibleFields)
  return { ...side, shown: shown ?? [], known: !!fields, more: (fields?.length ?? 0) - (shown?.length ?? 0) }
}))

/** Rows share one height and fill the diagram, so a row's center follows from its index without measuring. */
function wire(side: string, index: number, count: number) {
  const y = (index + 0.5) / count * 100
  return side === 'input' ? `M0,${y} C55,${y} 45,50 100,50` : `M0,50 C55,50 45,${y} 100,${y}`
}
</script>

<template>
  <div class="@container">
    <div class="canvas rounded-lg border p-4 @3xl:px-6 @3xl:py-5">
      <div class="grid gap-y-3 @3xl:grid-cols-[minmax(0,1fr)_clamp(2.5rem,7cqw,6rem)_minmax(11rem,16rem)_clamp(2.5rem,7cqw,6rem)_minmax(0,1fr)] @3xl:gap-y-1">
        <div class="node relative min-w-0 self-center rounded-lg border bg-card px-4 py-3 wrap-anywhere @3xl:col-start-3 @3xl:row-start-2">
          <h5 class="leading-snug font-semibold">
            {{ entry.title }}
          </h5>
          <code class="block text-xs leading-5 text-muted-foreground">{{ entry.key }}</code>
          <p
            v-if="entry.description && entry.description !== entry.title"
            class="mt-1 text-sm text-muted-foreground"
          >
            {{ entry.description }}
          </p>
        </div>
        <template
          v-for="side in sides"
          :key="side.key"
        >
          <h6
            class="text-sm font-medium text-muted-foreground @3xl:row-start-1"
            :class="side.key === 'input' ? '@3xl:col-start-1' : '@3xl:col-start-5'"
          >
            {{ side.label }}
          </h6>
          <svg
            aria-hidden="true"
            viewBox="0 0 100 100"
            preserveAspectRatio="none"
            class="wires hidden size-full @3xl:row-start-2 @3xl:block"
            :class="side.key === 'input' ? '@3xl:col-start-2' : '@3xl:col-start-4'"
          >
            <path
              v-for="(field, index) in side.shown"
              :key="field.name"
              :d="wire(side.key, index, side.shown.length)"
              :stroke-dasharray="field.required ? undefined : '4 4'"
            />
            <path
              v-if="!side.shown.length"
              :d="wire(side.key, 0, 1)"
              stroke-dasharray="4 4"
            />
          </svg>
          <ul
            v-if="side.shown.length"
            class="grid min-w-0 @3xl:row-start-2 @3xl:auto-rows-fr"
            :class="side.key === 'input' ? '@3xl:col-start-1' : '@3xl:col-start-5'"
          >
            <li
              v-for="field in side.shown"
              :key="field.name"
              class="grid items-center py-1"
            >
              <div class="relative rounded-md border bg-card px-3 py-1.5 text-sm">
                <span
                  aria-hidden="true"
                  class="port absolute top-1/2 hidden size-2 -translate-y-1/2 rounded-full @3xl:block"
                  :class="side.key === 'input' ? '-right-1' : '-left-1'"
                />
                <div class="flex flex-wrap items-center gap-x-2 gap-y-1">
                  <code class="font-medium wrap-anywhere">{{ field.name }}</code>
                  <span
                    v-if="field.required"
                    class="ms-auto text-xs text-muted-foreground"
                  >Required</span>
                  <DataTypeBadge
                    :type="field.type"
                    :class="{ 'ms-auto': !field.required }"
                  >
                    {{ inputFieldTypes[field.type] }}
                  </DataTypeBadge>
                </div>
                <p
                  v-if="field.description"
                  :title="field.description"
                  class="line-clamp-2 text-muted-foreground wrap-anywhere"
                >
                  {{ field.description }}
                </p>
              </div>
            </li>
          </ul>
          <p
            v-else
            class="self-center rounded-md border border-dashed bg-card px-3 py-2 text-sm text-muted-foreground @3xl:row-start-2"
            :class="side.key === 'input' ? '@3xl:col-start-1' : '@3xl:col-start-5'"
          >
            {{ side.known ? 'No fields defined.' : 'Too detailed to draw. See the JSON schema.' }}
          </p>
          <button
            v-if="side.more"
            type="button"
            class="w-fit text-sm text-primary-text hover:underline @3xl:row-start-3"
            :class="side.key === 'input' ? '@3xl:col-start-1' : '@3xl:col-start-5'"
            @click="expanded[side.key] = true"
          >
            Show {{ side.more }} more {{ side.more === 1 ? 'field' : 'fields' }}
          </button>
        </template>
      </div>
    </div>
    <div class="mt-1 flex flex-wrap items-start gap-x-6 text-xs">
      <details
        v-for="side in sides"
        :key="side.key"
        class="min-w-0 open:basis-full"
      >
        <summary class="w-fit cursor-pointer rounded-sm py-1 text-muted-foreground hover:text-foreground">
          {{ side.label }} JSON schema
        </summary>
        <pre class="mt-1 max-h-80 overflow-auto rounded-md border bg-card p-3">{{ side.schema }}</pre>
      </details>
    </div>
  </div>
</template>

<style scoped>
/* The same dotted surface as the flow canvas, where these entry points are used. */
.canvas {
  background: radial-gradient(circle, color-mix(in oklab, var(--foreground) 14%, transparent) 1px, transparent 1px) 0 0 / 16px 16px var(--background);
}
.node {
  border-color: color-mix(in oklab, var(--package-color) 55%, var(--border));
  box-shadow: 0 0 0 4px color-mix(in oklab, var(--package-color) 12%, transparent);
}
.port {
  background: color-mix(in oklab, var(--package-color) 70%, var(--background));
}
.wires path {
  fill: none;
  stroke: color-mix(in oklab, var(--package-color) 70%, var(--background));
  stroke-width: 1.5;
  vector-effect: non-scaling-stroke;
}
</style>
