<script setup lang="ts">
import { useId, type Component } from 'vue'

import { toneColors, type Tone } from '@/flow/overview'

/** Rows that share a state. Leave out the count if the group continues on another page. */
defineProps<{ icon: Component; tone: Tone; title: string; hint: string; count?: number }>()
const id = useId()
</script>

<template>
  <section :aria-labelledby="id">
    <header class="flex items-start gap-3 border-b pb-3">
      <component
        :is="icon"
        class="mt-0.5 size-5 shrink-0"
        :class="toneColors[tone]"
        aria-hidden="true"
      />
      <div class="min-w-0 flex-1">
        <h2
          :id="id"
          class="font-semibold"
        >
          {{ title }}
        </h2>
        <p class="max-w-prose text-sm text-muted-foreground">
          {{ hint }}
        </p>
      </div>
      <span
        v-if="count !== undefined"
        class="text-xl leading-6 font-semibold tabular-nums"
      >{{ count }}</span>
    </header>
    <ul
      :aria-labelledby="id"
      class="divide-y"
    >
      <slot />
    </ul>
  </section>
</template>
