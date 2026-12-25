<script setup lang="ts">
import { CircleCheck, CircleDashed, CircleMinus } from '@lucide/vue'
import { computed } from 'vue'
import { QualityCheckStatus, type QualityCheck, type QualityRule } from '@/gen/wormation/v1/plugin_pb'
import { qualityLevels } from '@/lib/pluginQuality'
import PluginQualityBadge from './PluginQualityBadge.vue'

// Without `checks` this explains the rules themselves.
const props = defineProps<{ rules: QualityRule[]; checks?: QualityCheck[] }>()
const states = {
  [QualityCheckStatus.UNSPECIFIED]: { icon: CircleDashed, label: 'Unknown', color: 'text-muted-foreground' },
  [QualityCheckStatus.DONE]: { icon: CircleCheck, label: 'Passed', color: 'text-emerald-600 dark:text-emerald-400' },
  [QualityCheckStatus.TODO]: { icon: CircleDashed, label: 'Open', color: 'text-muted-foreground' },
  [QualityCheckStatus.EXEMPT]: { icon: CircleMinus, label: 'Not applicable', color: 'text-sky-600 dark:text-sky-400' },
}
const groups = computed(() => [...qualityLevels].reverse().map(level => {
  const rules = props.rules.filter(rule => rule.level === level.value).map(rule => {
    const check = props.checks?.find(item => item.rule === rule.id)
    return { ...rule, note: check?.note, state: states[check?.status ?? QualityCheckStatus.UNSPECIFIED] }
  })
  return { ...level, rules, met: rules.filter(rule => rule.state.label === 'Passed' || rule.state.label === 'Not applicable').length }
}).filter(level => level.rules.length))
</script>

<template>
  <ol class="space-y-3">
    <li
      v-for="level in groups"
      :key="level.value"
      class="rounded-lg border p-3"
    >
      <div class="flex flex-wrap items-center gap-2">
        <PluginQualityBadge :level="level.value" />
        <span class="min-w-0 flex-1 text-xs text-muted-foreground">{{ level.meaning }}</span>
        <span
          v-if="checks"
          class="text-xs tabular-nums text-muted-foreground"
        >{{ level.met }} of {{ level.rules.length }}</span>
      </div>
      <ul class="mt-2 space-y-1.5 text-sm">
        <li
          v-for="rule in level.rules"
          :key="rule.id"
          class="flex items-start gap-2"
        >
          <template v-if="checks">
            <component
              :is="rule.state.icon"
              class="mt-0.5 size-4 shrink-0"
              :class="rule.state.color"
              aria-hidden="true"
            />
            <span class="sr-only">{{ rule.state.label }}:</span>
          </template>
          <span class="min-w-0 [overflow-wrap:anywhere]">{{ rule.title }}
            <span
              v-if="rule.note"
              class="block text-xs text-muted-foreground"
            >{{ rule.note }}</span>
          </span>
        </li>
      </ul>
    </li>
  </ol>
</template>
