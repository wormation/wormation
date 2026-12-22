<script setup lang="ts">
import { computed, ref } from 'vue'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Button } from '@/components/ui/button'
import { parseItems, pinBytes, readPins, validatePins, type Pins } from './pins'

const props = defineProps<{ nodeId: string; ports: string[]; pins?: string }>()
const emit = defineEmits<{ apply: [pins: Pins]; close: [] }>()
const port = ref(props.ports[0] ?? 'main')
const error = ref('')
// Every port keeps its text until all of them are saved together. An absent port is omitted.
const drafts = ref<Record<string, string>>(Object.fromEntries(
  Object.entries(readPins(props.pins)).map(([key, items]) => [key, JSON.stringify(items, null, 2)]),
))
const text = computed({
  get: () => drafts.value[port.value] ?? '',
  set: (value) => { drafts.value[port.value] = value; error.value = '' },
})
const bytes = computed(() => {
  try {
    return pinBytes(Object.fromEntries(Object.entries(drafts.value).map(([key, json]) => [key, parseItems(json)])))
  } catch {
    return undefined
  }
})
function count(name: string) {
  const json = drafts.value[name]
  if (json === undefined) return 'returns no items'
  try {
    return `${parseItems(json).length} items`
  } catch {
    return 'invalid'
  }
}
function omit() {
  drafts.value = Object.fromEntries(Object.entries(drafts.value).filter(([key]) => key !== port.value))
  error.value = ''
}

function save() {
  const pins: Pins = {}
  for (const name of Object.keys(drafts.value)) {
    try {
      pins[name] = parseItems(drafts.value[name] ?? '')
    } catch (e) {
      port.value = name
      error.value = `${name}: ${e instanceof Error ? e.message : 'Invalid sample'}`
      return
    }
  }
  try {
    validatePins(pins, props.ports)
    emit('apply', pins)
    emit('close')
  } catch (e) {
    error.value = e instanceof Error ? e.message : 'Invalid sample'
  }
}
</script>

<template>
  <Dialog
    open
    @update:open="emit('close')"
  >
    <DialogContent class="max-h-[90dvh] overflow-auto">
      <DialogHeader>
        <DialogTitle>Edit pinned data · {{ nodeId }}</DialogTitle>
        <DialogDescription>
          Manual runs use these items instead of running the node. Ports without data return no items.
          Saving the flow stores them.
        </DialogDescription>
      </DialogHeader>
      <p class="text-sm">
        {{ bytes === undefined ? 'Check the JSON to see its size.' : `${bytes.toLocaleString()} of 1,048,576 bytes` }}
      </p>
      <div
        class="flex flex-wrap gap-2"
        role="group"
        aria-label="Output port"
      >
        <Button
          v-for="name in ports"
          :key="name"
          size="sm"
          :variant="port === name ? 'default' : 'outline'"
          :aria-pressed="port === name"
          @click="port = name"
        >
          {{ name }} · {{ count(name) }}
        </Button>
      </div>
      <label class="grid gap-2 text-sm">Pinned output of {{ port }} · JSON array of objects
        <textarea
          v-model="text"
          rows="9"
          class="rounded-md border bg-background p-3 font-mono text-xs"
          placeholder="[]"
          spellcheck="false"
        />
      </label>
      <p
        v-if="error"
        role="alert"
        class="text-sm text-destructive"
      >
        {{ error }}
      </p>
      <div class="flex flex-wrap justify-end gap-2">
        <Button
          variant="outline"
          class="me-auto"
          :disabled="drafts[port] === undefined"
          @click="omit"
        >
          Clear port
        </Button>
        <Button
          variant="outline"
          @click="emit('close')"
        >
          Cancel
        </Button>
        <Button @click="save">
          Save pinned data
        </Button>
      </div>
    </DialogContent>
  </Dialog>
</template>
