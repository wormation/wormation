<script setup lang="ts">
import { History, Workflow } from '@lucide/vue'
import { tokenStyles, type SchemePreview } from '@/appearance/customSchemes'
import { evaluateSchemeContrast } from '@/appearance/presets'
import { Button } from '@/components/ui/button'
defineProps<SchemePreview>()
</script>

<template>
  <div
    data-scheme="draft"
    :class="{ dark: mode === 'dark' }"
    :style="tokenStyles(tokens)"
    class="overflow-hidden rounded-lg border bg-background text-foreground"
  >
    <div
      class="flex items-center gap-3 border-b px-4 text-sm font-medium"
      style="background:var(--app-header)"
    >
      <span class="flex items-center gap-1.5 border-b-2 border-primary-text py-3">
        <Workflow
          class="size-[15px]"
          aria-hidden="true"
        />
        Flows
      </span>
      <span
        aria-hidden="true"
        class="h-4 w-px bg-muted-foreground/35"
      />
      <span class="flex items-center gap-1.5 py-3 text-muted-foreground">
        <History
          class="size-[15px]"
          aria-hidden="true"
        />
        Executions
      </span>
    </div>
    <div class="m-4 grid gap-3 rounded-md border bg-card p-4">
      <div>
        <strong>Sync orders</strong><p class="text-muted-foreground">
          Last run 2 minutes ago
        </p>
      </div>
      <div class="flex flex-wrap gap-2">
        <Button
          v-for="variant in (['default','secondary','outline','destructive'] as const)"
          :key="variant"
          :variant="variant"
          size="sm"
          type="button"
          tabindex="-1"
        >
          {{ { default: 'Run', secondary: 'Save', outline: 'Edit', destructive: 'Delete' }[variant] }}
        </Button>
      </div>
      <input
        readonly
        value="Order ID"
        aria-label="Sample field"
        class="min-w-0 rounded border border-input bg-background p-2 ring-2 ring-ring/50"
      >
      <div class="flex flex-wrap gap-2 text-xs">
        <span
          v-for="status in ['success', 'info', 'warning', 'destructive']"
          :key="status"
          class="rounded-full border px-2 py-1"
          :style="{ color: `var(--${status})` }"
        >{{ status === 'destructive' ? 'error' : status }}</span>
      </div>
      <code class="rounded bg-muted p-2">{ "synced": <span style="color:var(--json-literal)">true</span> }</code>
      <div class="flex items-center justify-between">
        <span class="rounded border border-primary-text p-2">HTTP Request</span><span class="text-primary-text underline">View run</span>
      </div>
    </div>
  </div>
  <details
    open
    class="mt-4"
  >
    <summary class="cursor-pointer font-medium">
      WCAG AA contrast
    </summary>
    <p class="mb-2 text-xs text-muted-foreground">
      Warnings are advisory. Aim for 4.5:1 for text and 3:1 for controls.
    </p>
    <div
      v-for="pair in evaluateSchemeContrast(tokens)"
      :key="pair.label"
      class="flex gap-3 py-0.5 text-xs tabular-nums"
    >
      <span class="mr-auto">{{ pair.label }}</span>{{ pair.ratio.toFixed(2) }}:1
      <span
        class="w-16 rounded bg-muted text-center"
        :class="pair.pass ? 'text-success' : 'text-warning'"
      >{{ pair.pass ? 'Pass' : 'Warning' }}</span>
    </div>
  </details>
</template>
