<script setup lang="ts">
import type { Component } from 'vue'

import type { Tone } from '@/flow/overview'
import { toneColors } from '@/flow/overview'

/** The answer to the page's main question, in one sentence. */
defineProps<{ icon: Component; tone: Tone; title: string }>()
</script>

<template>
  <div class="flex min-w-0 items-start gap-3">
    <component
      :is="icon"
      class="mt-0.5 size-7 shrink-0"
      :class="toneColors[tone]"
      aria-hidden="true"
    />
    <div class="min-w-0 space-y-1">
      <p
        role="status"
        class="text-xl leading-8 font-semibold text-balance"
      >
        {{ title }}
      </p>
      <div class="max-w-prose text-sm text-muted-foreground">
        <slot />
      </div>
    </div>
  </div>
</template>
