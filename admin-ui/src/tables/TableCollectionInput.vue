<script setup lang="ts">
import { X } from '@lucide/vue'
import { computed, ref } from 'vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import type { InternalColumnSpec } from '@/gen/wormation/v1/table_pb'
import { collectionEntries, collectionIssue, Kind, selectOptions } from './values'

const props = defineProps<{ spec: InternalColumnSpec; label: string; id?: string; disabled?: boolean; filter?: boolean }>()
const model = defineModel<string>({ required: true })
const draft = ref('')
const error = ref('')
const entries = computed(() => collectionEntries(props.spec, model.value))
const keys = computed(() => entries.value.map(item => item.key))
const choices = computed(() => selectOptions(props.spec).filter(option =>
  (props.filter || !option.archived) && !keys.value.includes(option.key)))

function update(next: string[]) {
  error.value = collectionIssue(props.spec, next)
  if (error.value) return
  model.value = JSON.stringify(props.spec.kind === Kind.TAGS ? next.map(entry => entry.trim()) : next)
  draft.value = ''
}

function choose(event: Event) {
  if (event.target instanceof HTMLSelectElement && event.target.value) {
    update([...keys.value, event.target.value])
    event.target.value = ''
  }
}
</script>

<template>
  <fieldset
    :disabled="disabled"
    :aria-label="label"
    class="min-w-0 space-y-1.5 rounded-md bg-background p-1 text-sm"
    @keydown.tab.stop
  >
    <select
      v-if="spec.kind === Kind.MULTI_SELECT"
      :id="id"
      :aria-label="label"
      class="h-8 w-full rounded-md border bg-background px-2"
      @change="choose"
    >
      <option value="">
        Add an option…
      </option>
      <option
        v-for="option in choices"
        :key="option.key"
        :value="option.key"
      >
        {{ option.label }}{{ option.archived ? ' (Archived)' : '' }}
      </option>
    </select>
    <div
      v-else
      class="flex min-w-0 gap-1"
    >
      <Input
        :id="id"
        v-model="draft"
        :aria-label="label"
        placeholder="Enter a tag and press Enter"
        pattern="^$"
        title="Press Enter or choose Add to include this tag, or delete the text."
        @update:model-value="error = ''"
        @keydown.enter.exact.stop.prevent="!$event.isComposing && update([...keys, draft])"
      />
      <Button
        type="button"
        size="sm"
        variant="outline"
        :disabled="!draft"
        :aria-label="`Add tag to ${label}`"
        @click="update([...keys, draft])"
      >
        Add
      </Button>
    </div>
    <div
      class="flex max-h-40 flex-wrap gap-1 overflow-auto"
      aria-live="polite"
    >
      <button
        v-for="item in entries"
        :key="item.key"
        type="button"
        class="inline-flex max-w-full items-center gap-1 rounded bg-muted px-1.5 py-1 text-xs focus-visible:ring-2 focus-visible:ring-ring"
        :aria-label="`Remove ${item.label}`"
        @click="update(keys.filter(key => key !== item.key))"
      >
        <span
          v-if="item.color"
          class="size-2 shrink-0 rounded-full"
          :style="{ backgroundColor: item.color }"
        />
        <span class="truncate">{{ item.label }}</span>
        <X class="size-3 shrink-0" />
      </button>
      <span
        v-if="!entries.length"
        class="text-xs text-muted-foreground"
      >{{ filter ? 'Choose at least one entry' : 'No selections' }}</span>
    </div>
    <button
      type="button"
      class="text-xs text-primary-text underline"
      :aria-label="`Clear selections for ${label}`"
      @click="update([])"
    >
      Clear selections
    </button>
    <p
      v-if="draft && !error"
      class="text-xs text-muted-foreground"
    >
      Press Enter or choose Add to include this tag.
    </p>
    <p
      v-if="error"
      role="alert"
      class="text-xs text-destructive"
    >
      {{ error }}
    </p>
  </fieldset>
</template>
