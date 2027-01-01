<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import CredentialReuse from '@/components/plugins/CredentialReuse.vue'
import { Button } from '@/components/ui/button'
import type { PluginCredentialCandidate } from '@/gen/wormation/v1/plugin_pb'

/** Tenant-wide reuse of one original account. Independent of the draft edit around it. */
const props = defineProps<{
  candidate: PluginCredentialCandidate
  nodes: string[]
  target: string
  signer: string
  disabled: boolean
}>()
const emit = defineEmits<{ grant: [approval: { acknowledgeUnsigned: boolean, routeReview: string, moveHere: boolean }] }>()
const open = ref(false)
const selected = ref(false)
const accepted = ref(false)
const trusted = ref(false)
const move = ref(false)
const ready = computed(() => selected.value && (props.signer || trusted.value) &&
  (accepted.value || !props.candidate.routes?.added.length))

watch(() => [props.candidate, props.nodes.join('\n'), props.target, open.value], () => {
  selected.value = accepted.value = trusted.value = move.value = false
})
function grant() {
  emit('grant', {
    acknowledgeUnsigned: trusted.value,
    moveHere: move.value,
    routeReview: accepted.value ? props.candidate.routes?.id ?? '' : '',
  })
}
</script>

<template>
  <section
    class="space-y-2 rounded-lg border p-3"
    :aria-label="`Reuse ${candidate.name}`"
  >
    <p>
      <strong>{{ candidate.name }}</strong> can be reused with {{ target }}.
      <span class="text-muted-foreground">Used by {{ nodes.join(', ') }}.</span>
    </p>
    <Button
      size="sm"
      variant="outline"
      :aria-expanded="open"
      :disabled="disabled"
      @click="open = !open"
    >
      {{ open ? 'Close review' : 'Review reuse' }}
    </Button>
    <template v-if="open">
      <CredentialReuse
        v-model:selected="selected"
        v-model:accepted="accepted"
        :candidate="candidate"
        eligible
      />
      <label
        v-if="!signer && selected"
        class="flex gap-2"
      >
        <input
          v-model="trusted"
          type="checkbox"
        >
        I trust this unsigned version to use the selected credential.
      </label>
      <label
        v-if="selected"
        class="flex gap-2"
      >
        <input
          v-model="move"
          type="checkbox"
        >
        Also move {{ candidate.name }} to {{ target }}. Nodes on {{ candidate.sourceVersion }} keep working.
      </label>
      <p class="text-xs text-muted-foreground">
        Granting access applies to the whole tenant right away and is separate from Apply to draft.
        If you cancel the draft edit, the grant stays. Revoke it in Plugins → Manage capabilities.
      </p>
      <Button
        size="sm"
        :disabled="disabled || !ready"
        @click="grant"
      >
        Grant access
      </Button>
    </template>
  </section>
</template>
