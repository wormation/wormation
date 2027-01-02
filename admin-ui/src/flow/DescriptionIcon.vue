<script setup lang="ts">
import { Info } from '@lucide/vue'
import { PopoverRoot, PopoverTrigger, PopoverPortal, PopoverContent } from 'reka-ui'
import RichTextBody from '@/components/RichTextBody.vue'

defineOptions({ inheritAttrs: false })
defineProps<{ name: string; text: string }>()
</script>

<template>
  <PopoverRoot>
    <PopoverTrigger
      data-node-description
      class="nodrag nopan grid size-6 shrink-0 place-items-center rounded-full bg-card text-primary hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring"
      v-bind="$attrs"
      :aria-label="`Show description for ${name}`"
      @click.stop
      @dblclick.stop
      @keydown.stop
    >
      <Info
        class="size-4"
        aria-hidden="true"
      />
    </PopoverTrigger>
    <PopoverPortal>
      <PopoverContent
        :aria-label="`Description for ${name}`"
        side="top"
        :side-offset="8"
        :collision-padding="8"
        class="nowheel z-50 max-h-[min(24rem,var(--reka-popover-content-available-height))] w-[min(20rem,90vw)] overflow-auto rounded-lg border bg-popover p-3 text-sm text-popover-foreground shadow-md"
      >
        <RichTextBody :text="text" />
      </PopoverContent>
    </PopoverPortal>
  </PopoverRoot>
</template>
