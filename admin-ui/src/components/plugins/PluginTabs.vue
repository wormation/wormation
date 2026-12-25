<script setup lang="ts">
import { BadgeCheck, ChevronDown, Code, GitBranch, PackageCheck, Store } from '@lucide/vue'
import {
  DropdownMenuContent, DropdownMenuPortal, DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuRoot,
  DropdownMenuTrigger,
} from 'reka-ui'
import { computed } from 'vue'
import { Button } from '@/components/ui/button'
import { ToggleGroup, ToggleGroupItem } from '@/components/ui/toggle-group'

const props = defineProps<{ installed: number; curated: boolean; disabled?: boolean }>()
const tab = defineModel<string>({ required: true })
const community = { value: 'Marketplace', label: 'Community marketplace', hint: 'Published by anyone, usually not tested by us', icon: Store }
// Without the catalog, the marketplace is the only list and stays in view.
const main = computed(() => [
  { value: 'Installed', label: 'Installed', icon: PackageCheck },
  props.curated ? { value: 'Curated', label: 'Plugin catalog', icon: BadgeCheck } : community,
])
const more = computed(() => [
  ...(props.curated ? [community] : []),
  { value: 'Private sources', label: 'Private sources', hint: 'Packages from your Git repositories', icon: GitBranch },
  { value: 'Development', label: 'Development', hint: 'Templates and linked builds', icon: Code },
])
// Instances are a page of the marketplace.
const section = computed(() => tab.value === 'Marketplace instances' ? 'Marketplace' : tab.value)
const current = computed(() => more.value.find(item => item.value === section.value))
const active = 'bg-primary/10 font-semibold text-foreground'
</script>

<template>
  <div class="flex flex-wrap items-center gap-1 border-b pb-2">
    <ToggleGroup
      type="single"
      aria-label="Plugin sections"
      class="flex flex-wrap justify-start gap-1 rounded-none"
      :disabled="disabled"
      :model-value="section"
      @update:model-value="value => value && (tab = value as string)"
    >
      <ToggleGroupItem
        v-for="item in main"
        :key="item.value"
        :value="item.value"
        :aria-label="item.label"
        class="h-9 flex-none gap-2 rounded-lg! px-3 text-muted-foreground data-[state=on]:bg-primary/10 data-[state=on]:font-semibold data-[state=on]:text-foreground"
      >
        <component
          :is="item.icon"
          class="size-4"
          aria-hidden="true"
        />
        <span>{{ item.label }}</span>
        <span
          v-if="item.value === 'Installed' && props.installed"
          class="rounded-full bg-muted px-1.5 text-xs tabular-nums"
        >{{ props.installed }}</span>
      </ToggleGroupItem>
    </ToggleGroup>
    <DropdownMenuRoot>
      <DropdownMenuTrigger as-child>
        <Button
          variant="ghost"
          class="gap-2 rounded-lg px-3"
          :class="current ? active : 'font-medium text-muted-foreground'"
          :disabled="disabled"
          :aria-label="current ? `More plugin sections, current: ${current.label}` : 'More plugin sections'"
        >
          <component
            :is="current.icon"
            v-if="current"
            aria-hidden="true"
          />
          {{ current?.label ?? 'More' }}
          <ChevronDown aria-hidden="true" />
        </Button>
      </DropdownMenuTrigger>
      <DropdownMenuPortal>
        <DropdownMenuContent
          class="z-50 w-80 max-w-(--reka-dropdown-menu-content-available-width) rounded-md border bg-popover p-1 text-sm text-popover-foreground shadow-md"
          align="start"
          :side-offset="6"
          :collision-padding="8"
        >
          <DropdownMenuRadioGroup
            :model-value="section"
            @update:model-value="value => tab = value as string"
          >
            <DropdownMenuRadioItem
              v-for="item in more"
              :key="item.value"
              :value="item.value"
              :text-value="item.label"
              class="flex cursor-default items-start gap-2.5 rounded-sm px-2 py-2 outline-none data-highlighted:bg-accent data-highlighted:text-accent-foreground data-[state=checked]:bg-primary/10"
            >
              <component
                :is="item.icon"
                class="mt-0.5 size-4 shrink-0"
                aria-hidden="true"
              />
              <span>
                <span class="block font-medium">{{ item.label }}</span>
                <span class="block text-xs text-muted-foreground">{{ item.hint }}</span>
              </span>
            </DropdownMenuRadioItem>
          </DropdownMenuRadioGroup>
        </DropdownMenuContent>
      </DropdownMenuPortal>
    </DropdownMenuRoot>
  </div>
</template>
