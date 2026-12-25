<script setup lang="ts">
import { Code, GitBranch, PackageCheck, Server, Sparkles, Store } from '@lucide/vue'
import { ToggleGroup, ToggleGroupItem } from '@/components/ui/toggle-group'

const props = defineProps<{ installed: number; curated: boolean; disabled?: boolean }>()
const tab = defineModel<string>({ required: true })
const tabs = [
  { value: 'Installed', icon: PackageCheck },
  { value: 'Curated', icon: Sparkles },
  { value: 'Marketplace', icon: Store },
  { value: 'Marketplace instances', icon: Server, separate: true },
  { value: 'Private sources', icon: GitBranch },
  { value: 'Development', icon: Code },
]
</script>

<template>
  <ToggleGroup
    type="single"
    aria-label="Plugin sections"
    class="flex w-full flex-wrap justify-start gap-1 rounded-none border-b pb-2"
    :disabled="disabled"
    :model-value="tab"
    @update:model-value="value => value && (tab = value as string)"
  >
    <template
      v-for="item in tabs"
      :key="item.value"
    >
      <span
        v-if="item.separate"
        class="mx-1 hidden h-6 w-px self-center bg-border lg:block"
        aria-hidden="true"
      />
      <ToggleGroupItem
        v-if="item.value !== 'Curated' || props.curated || tab === 'Curated'"
        :value="item.value"
        :aria-label="item.value"
        class="h-9 flex-none gap-2 rounded-lg! px-3 text-muted-foreground data-[state=on]:bg-primary/10 data-[state=on]:font-semibold data-[state=on]:text-foreground"
      >
        <component
          :is="item.icon"
          class="size-4"
          aria-hidden="true"
        />
        <span>{{ item.value }}</span>
        <span
          v-if="item.value === 'Installed' && props.installed"
          class="rounded-full bg-muted px-1.5 text-xs tabular-nums"
        >{{ props.installed }}</span>
      </ToggleGroupItem>
    </template>
  </ToggleGroup>
</template>
