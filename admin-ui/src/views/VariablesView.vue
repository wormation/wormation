<script setup lang="ts">
import EnvironmentVariables from '@/components/EnvironmentVariables.vue'
</script>

<template>
  <div class="mx-auto max-w-6xl space-y-4 p-5">
    <h1 class="text-2xl font-semibold">
      Variables
    </h1>
    <p class="text-sm text-muted-foreground">
      Read these values in a flow with <code>$vars</code>. Changes apply to future runs, including published flows.
      Queued and running executions keep their original values. Store secrets in
      <RouterLink
        to="/credentials"
        class="text-primary-text underline underline-offset-2"
      >Credentials</RouterLink>.
    </p>
    <EnvironmentVariables />
  </div>
</template>
