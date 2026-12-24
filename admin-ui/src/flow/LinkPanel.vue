<script setup lang="ts">
import { ArrowRight, ListChecks } from '@lucide/vue'
import { computed, ref, useId } from 'vue'

import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'

import type { LinkRole } from './links'

type Peer = { id: string; name: string }
const props = defineProps<{
  name: string
  role: LinkRole
  /** Current peers in the order of their connections. */
  peers: Peer[]
  /** Every node of the other kind. */
  choices: Peer[]
  readonly: boolean
  canCreate: boolean
  /** Why `id` cannot be added to the selected peers. */
  problem: (id: string, selected: string[]) => string | undefined
}>()
const emit = defineEmits<{ go: [id: string]; apply: [peers: string[], create: boolean] }>()

const words = computed(() => props.role === 'out'
  ? { title: 'Destinations', other: 'Link In', choose: 'Choose destinations…', empty: 'Items go nowhere yet. Choose at least one Link In.' }
  : { title: 'Sources', other: 'Link Out', choose: 'Choose sources…', empty: 'No items arrive yet. Choose at least one Link Out.' })
const headingId = useId()
const searchId = useId()
const open = ref(false)
const query = ref('')
const selected = ref<string[]>([])

function choose() {
  query.value = ''
  selected.value = props.peers.map(peer => peer.id)
  open.value = true
}
const matches = computed(() => {
  const text = query.value.trim().toLowerCase()
  return props.choices.filter(({ id, name }) => `${name} ${id}`.toLowerCase().includes(text)).map(choice => {
    const checked = selected.value.includes(choice.id)
    return { ...choice, checked, reason: checked ? undefined : props.problem(choice.id, selected.value) }
  })
})
function toggle(id: string, checked: boolean) {
  selected.value = checked ? [...selected.value, id] : selected.value.filter(peer => peer !== id)
}
function apply(create = false) {
  open.value = false
  emit('apply', selected.value, create)
}
</script>

<template>
  <section
    class="space-y-2 text-sm"
    :aria-labelledby="headingId"
  >
    <h3
      :id="headingId"
      class="font-medium"
    >
      {{ words.title }}
    </h3>
    <p
      v-if="!peers.length"
      class="text-muted-foreground"
    >
      {{ words.empty }}
    </p>
    <ul
      v-else
      class="divide-y rounded-md border"
      :aria-labelledby="headingId"
    >
      <li
        v-for="peer in peers"
        :key="peer.id"
        class="flex items-center gap-2 px-2 py-1"
      >
        <span class="min-w-0 flex-1 wrap-anywhere">
          {{ peer.name }}
          <span class="block font-mono text-xs text-muted-foreground">{{ peer.id }}</span>
        </span>
        <Button
          variant="ghost"
          size="sm"
          :aria-label="`Go to node ${peer.name} (${peer.id})`"
          @click="emit('go', peer.id)"
        >
          Go to node <ArrowRight />
        </Button>
      </li>
    </ul>
    <Button
      v-if="!readonly"
      variant="outline"
      size="sm"
      @click="choose"
    >
      <ListChecks /> {{ words.choose }}
    </Button>

    <Dialog v-model:open="open">
      <DialogContent class="max-h-[90dvh] overflow-auto">
        <DialogHeader>
          <DialogTitle>{{ words.title }} of {{ name }}</DialogTitle>
          <DialogDescription>
            {{ role === 'out'
              ? 'Each selected Link In receives every item.'
              : 'Items from the selected Link Outs arrive as one list.' }}
          </DialogDescription>
        </DialogHeader>
        <form
          class="grid min-w-0 gap-3 text-sm"
          @submit.prevent="apply()"
        >
          <template v-if="choices.length">
            <label
              :for="searchId"
              class="sr-only"
            >Search {{ words.other }} nodes</label>
            <Input
              :id="searchId"
              v-model="query"
              type="search"
              placeholder="Search by name or ID"
              autocomplete="off"
              @keydown.enter.prevent
            />
            <ul
              class="max-h-72 overflow-auto rounded-md border"
              :aria-label="`${words.other} nodes`"
            >
              <li
                v-for="choice in matches"
                :key="choice.id"
              >
                <label
                  class="flex items-start gap-2 px-2 py-1.5 hover:bg-accent has-disabled:opacity-60"
                >
                  <input
                    type="checkbox"
                    class="mt-1 accent-primary"
                    :checked="choice.checked"
                    :disabled="!!choice.reason"
                    @change="toggle(choice.id, !choice.checked)"
                  >
                  <span class="min-w-0 wrap-anywhere">
                    {{ choice.name }}
                    <span class="font-mono text-xs text-muted-foreground">{{ choice.id }}</span>
                    <span
                      v-if="choice.reason"
                      class="block text-xs"
                    >{{ choice.reason }}</span>
                  </span>
                </label>
              </li>
              <li
                v-if="!matches.length"
                class="px-2 py-1.5 text-muted-foreground"
              >
                No {{ words.other }} matches “{{ query }}”.
              </li>
            </ul>
          </template>
          <p v-else>
            This flow has no {{ words.other }} yet.
          </p>
          <div class="flex flex-wrap justify-end gap-2">
            <Button
              v-if="canCreate"
              type="button"
              variant="outline"
              class="mr-auto"
              @click="apply(true)"
            >
              Create {{ words.other }}
            </Button>
            <Button
              type="button"
              variant="outline"
              @click="open = false"
            >
              Cancel
            </Button>
            <Button
              v-if="choices.length"
              type="submit"
            >
              Apply
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  </section>
</template>
