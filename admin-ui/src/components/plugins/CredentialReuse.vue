<script setup lang="ts">
import { computed } from 'vue'
import type { PluginCredentialCandidate, PluginRoute } from '@/gen/wormation/v1/plugin_pb'

/** One saved account, the HTTP access its link grants and the explicit approval of anything new. */
const props = defineProps<{ candidate: PluginCredentialCandidate, eligible: boolean }>()
const selected = defineModel<boolean>('selected', { required: true })
const accepted = defineModel<boolean>('accepted', { required: true })
const added = computed(() => props.candidate.linked ? [] : props.candidate.routes?.added ?? [])
const removed = computed(() => props.candidate.linked ? [] : props.candidate.routes?.removed ?? [])
const rule = (route: PluginRoute) => `${route.method} ${route.path}`

function toggle(event: Event) {
  if (!(event.currentTarget instanceof HTMLInputElement)) return
  selected.value = event.currentTarget.checked
  accepted.value = false
}
</script>

<template>
  <div class="space-y-2 rounded-md border p-3">
    <label class="flex items-start gap-2">
      <input
        type="checkbox"
        :checked="selected"
        :disabled="!candidate.linked && !eligible"
        @change="toggle"
      >
      <span class="min-w-0 break-words">
        {{ candidate.name }} · {{ candidate.sourcePackage }} {{ candidate.sourceVersion }}<template v-if="candidate.targetVersion"> → {{ candidate.targetVersion }}</template><br>
        {{ candidate.origin }}
        <span
          v-if="candidate.routes"
          class="block"
        >Saved access: {{ candidate.routes.accessLabel || candidate.routes.access }}</span>
        <a
          v-if="candidate.linked"
          class="block underline"
          :href="`/credentials?credential=${encodeURIComponent(candidate.id)}`"
          target="_blank"
          rel="noopener"
        >Review flows using this credential</a>
        <span
          v-if="!eligible"
          class="block text-muted-foreground"
        >{{ candidate.reason || 'Approve the matching type and destination to allow access.' }}</span>
      </span>
    </label>
    <div
      v-if="added.length || removed.length"
      class="space-y-2 pl-6 text-xs"
    >
      <template v-if="added.length">
        <p class="font-medium">
          This version adds HTTP access to the account:
        </p>
        <ul class="list-disc pl-4">
          <li
            v-for="route in added"
            :key="rule(route)"
          >
            <code class="break-all">{{ rule(route) }}</code> and every path below it
          </li>
        </ul>
      </template>
      <template v-if="removed.length">
        <p>This version no longer uses:</p>
        <ul class="list-disc pl-4 text-muted-foreground">
          <li
            v-for="route in removed"
            :key="rule(route)"
          >
            <code class="break-all">{{ rule(route) }}</code>
          </li>
        </ul>
      </template>
      <label
        v-if="added.length && selected"
        class="flex gap-2 text-sm"
      >
        <input
          v-model="accepted"
          type="checkbox"
        >
        Allow this additional HTTP access for {{ candidate.name }}.
      </label>
    </div>
  </div>
</template>
