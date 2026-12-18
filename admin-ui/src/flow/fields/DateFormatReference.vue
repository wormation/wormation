<script setup lang="ts">
import { computed } from 'vue'
import type { DateFormat } from '@/gen/wormation/v1/flow_pb'
import { Button } from '@/components/ui/button'
import { supportsFormat, type FormatMode } from './dateExpressions'

const props = defineProps<{ formats: readonly DateFormat[]; query: string; mode?: FormatMode; insertable?: boolean }>()
const emit = defineEmits<{ insert: [format: DateFormat] }>()
const matches = computed(() => {
  const q = props.query.trim()
  const found = props.formats.filter(f => supportsFormat(f, props.mode) &&
    (q.startsWith('%') ? f.code.includes(q) : `${f.meaning} ${f.example}`.toLowerCase().includes(q.toLowerCase())))
  // An exact code wins over longer patterns containing it, including on Enter.
  const exact = found.find(f => f.code === q)
  if (!exact) return found
  return found.sort((a, b) => Number(b === exact) - Number(a === exact)
    || Number(b.pattern === exact.pattern) - Number(a.pattern === exact.pattern))
})
function insertFirst() {
  const first = matches.value.find(item => !item.parseOnly || props.mode === 'parseDate')
  if (first && props.insertable) emit('insert', first)
}
defineExpose({ insertFirst })
</script>

<template>
  <div class="space-y-2 text-xs">
    <p class="text-muted-foreground">
      <code>formatDate</code> writes text. <code>parseDate</code> reads a complete date.
      Use <code>%m</code> for month and <code>%M</code> for minute. Other text stays literal.
      Examples show 5 March 2026 in Europe/Berlin. Choose the time zone separately.
    </p>
    <p
      v-if="mode !== 'formatDate'"
      class="break-words"
    >
      <code>parseDate("05.03.2026 14:08:09", "%d.%m.%Y %H:%M:%S", "Europe/Berlin")</code>
      → <code>2026-03-05T14:08:09+01:00</code>
    </p>
    <p v-if="!formats.length">
      Format codes are unavailable on this server.
      <a
        class="underline"
        href="https://docs.rs/chrono/0.4.45/chrono/format/strftime/index.html"
        target="_blank"
        rel="noopener noreferrer"
      >Chrono reference</a>
    </p>
    <p v-else-if="!matches.length">
      No matching codes. Try “month” or “offset”.
    </p>
    <div class="max-h-60 overflow-y-auto">
      <div
        v-for="(item, index) in matches"
        :key="item.code"
        class="border-t py-1.5"
      >
        <h4
          v-if="matches[index - 1]?.pattern !== item.pattern"
          class="mb-1.5 font-semibold"
        >
          {{ item.pattern ? 'Whole patterns' : 'Individual codes' }}
        </h4>
        <Button
          v-if="insertable && (!item.parseOnly || mode === 'parseDate')"
          type="button"
          class="float-right ml-1"
          size="sm"
          variant="ghost"
          :aria-label="`Insert ${item.code}`"
          @click="emit('insert', item)"
        >
          Insert
        </Button>
        <code class="font-semibold break-all">{{ item.code }}</code> · {{ item.meaning }}
        <span v-if="item.formatOnly && !mode"> (format only)</span>
        <code class="block break-all whitespace-pre-wrap text-muted-foreground">{{ item.example }}</code>
      </div>
    </div>
  </div>
</template>
