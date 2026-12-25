<script setup lang="ts">
import { Award, Gem, Medal, ShieldCheck } from '@lucide/vue'
import { computed } from 'vue'
import { PluginQuality } from '@/gen/wormation/v1/plugin_pb'
import { qualityLabel, qualityLevels } from '@/lib/pluginQuality'

const props = defineProps<{ level: PluginQuality }>()
// Solid backgrounds: the badge also sits on top of screenshots.
const styles: Partial<Record<PluginQuality, { icon: typeof Award; color: string }>> = {
  [PluginQuality.PLATINUM]: { icon: Gem, color: 'border-violet-400 bg-linear-to-r from-violet-100 to-cyan-100 text-violet-950 dark:border-violet-500 dark:from-violet-950 dark:to-cyan-950 dark:text-violet-100' },
  [PluginQuality.GOLD]: { icon: Award, color: 'border-amber-500 bg-amber-100 text-amber-950 dark:border-amber-600 dark:bg-amber-950 dark:text-amber-100' },
  [PluginQuality.SILVER]: { icon: Medal, color: 'border-slate-400 bg-slate-100 text-slate-900 dark:border-slate-500 dark:bg-slate-800 dark:text-slate-100' },
  [PluginQuality.BRONZE]: { icon: ShieldCheck, color: 'border-orange-500 bg-orange-100 text-orange-950 dark:border-orange-700 dark:bg-orange-950 dark:text-orange-100' },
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
