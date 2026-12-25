<script setup lang="ts">
import { Award, Gem, Medal, ShieldCheck } from '@lucide/vue'
import { computed } from 'vue'
import { PluginQuality } from '@/gen/wormation/v1/plugin_pb'
import { qualityLabel, qualityLevels } from '@/lib/pluginQuality'

const props = defineProps<{ level: PluginQuality }>()
const styles: Partial<Record<PluginQuality, { icon: typeof Award; color: string }>> = {
  [PluginQuality.PLATINUM]: { icon: Gem, color: 'border-violet-500/30 bg-linear-to-r from-violet-500/15 to-cyan-500/15 text-violet-900 dark:text-violet-200' },
  [PluginQuality.GOLD]: { icon: Award, color: 'border-amber-500/40 bg-amber-400/20 text-amber-900 dark:text-amber-200' },
  [PluginQuality.SILVER]: { icon: Medal, color: 'border-slate-400/50 bg-slate-400/20 text-slate-800 dark:text-slate-200' },
  [PluginQuality.BRONZE]: { icon: ShieldCheck, color: 'border-orange-700/30 bg-orange-700/10 text-orange-900 dark:text-orange-200' },
}
const style = computed(() => styles[props.level])
const meaning = computed(() => qualityLevels.find(item => item.value === props.level)?.meaning)
</script>

<template>
  <span
    v-if="style"
    class="inline-flex shrink-0 items-center gap-1 rounded-full border px-2 py-0.5 text-xs font-semibold"
    :class="style.color"
    :title="meaning"
  >
    <component
      :is="style.icon"
      class="size-3.5"
      aria-hidden="true"
    /><span class="sr-only">Quality: </span>{{ qualityLabel(level) }}
  </span>
</template>
