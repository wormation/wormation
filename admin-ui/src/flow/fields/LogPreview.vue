<script setup lang="ts">
import { computed, inject, ref, watch } from 'vue'
import { runClient } from '@/api/client'
import { expressionInputPage } from '../dataMapping'
import type { Config } from '../schema'
import { useEditorTimezone } from '../timezone'

const props = defineProps<{ nodeId: string; config: Config }>()
const input = inject(expressionInputPage)
const timezone = useEditorTimezone()
const page = computed(() => input?.value?.nodeId === props.nodeId ? input.value : undefined)
const index = ref(0)
const result = ref('')
watch(page, () => { index.value = 0 })
watch([page, index, () => JSON.stringify(props.config), timezone], ([source, selected, configJson, zone], _, cleanup) => {
  result.value = ''
  if (!source?.items[selected]) return
  const controller = new AbortController()
  const { signal } = controller
  const timer = setTimeout(async () => {
    try {
      const { summary } = await runClient.previewLog({
        configJson, itemJson: JSON.stringify(source.items[selected]),
        itemIndex: source.offset + selected, timezone: zone.effective,
      }, { signal })
      if (signal.aborted) return
      if (!summary) {
        result.value = 'Preview unavailable.'
        return
      }
      const example = summary.examples[0]
      const text = example?.message ?? summary.message
      result.value = summary.unevaluated ? 'Condition could not be evaluated'
        : !summary.matched ? 'No match'
          : `Matches · ${text || 'Count only'}${summary.truncated || example?.truncated ? '… (truncated)' : ''}`
    } catch {
      if (!signal.aborted) result.value = 'Preview unavailable. Check the message, conditions and sample size.'
    }
  }, 250)
  cleanup(() => { clearTimeout(timer); controller.abort() })
}, { immediate: true })
</script>

<template>
  <div class="grid gap-1 border-t pt-2 text-xs">
    <template v-if="page?.items.length">
      <label class="flex items-center gap-2">
        Preview with
        <select
          v-model="index"
          class="rounded-md border bg-background p-1"
        >
          <option
            v-for="(_, i) in page.items"
            :key="i"
            :value="i"
          >
            Item {{ page.offset + i + 1 }}
          </option>
        </select>
      </label>
      <p
        role="status"
        class="break-words whitespace-pre-wrap"
      >
        {{ result || 'Previewing…' }}
      </p>
      <p class="text-muted-foreground">
        Preview uses only this item. Run the node for other inputs and run variables.
      </p>
    </template>
    <p
      v-else
      class="text-muted-foreground"
    >
      Load input to preview a match. For example, choose Warning and log orders where status equals review.
      Select Expression to insert order fields in the message.
    </p>
  </div>
</template>
