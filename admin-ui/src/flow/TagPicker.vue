<script setup lang="ts">
import { Plus, X } from '@lucide/vue'
import { computed, ref, useId } from 'vue'

import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'

const props = defineProps<{ suggestions: readonly string[]; existingOnly?: boolean; disabled?: boolean; inputId?: string }>()
const tags = defineModel<string[]>({ required: true })
const input = ref('')
const id = useId()
const choices = computed(() => props.suggestions.filter((tag) => !tags.value.includes(tag)))
const candidate = computed(() => {
  const typed = input.value.trim()
  if (!typed || tags.value.includes(typed)) return undefined
  const existing = choices.value.find((tag) => tag === typed)
    ?? choices.value.find((tag) => tag.toLowerCase() === typed.toLowerCase())
  if (existing) return existing
  if (!props.existingOnly && [...typed].length <= 40) return typed
  return undefined
})

function add() {
  if (!candidate.value || tags.value.length >= 20) return
  tags.value = [...tags.value, candidate.value]
  input.value = ''
}

/** Adds a typed tag before the form is saved. Returns the reason if it cannot be added. */
function commit() {
  const typed = input.value.trim()
  if (typed && !tags.value.includes(typed)) {
    if (tags.value.length >= 20) return 'Use up to 20 tags. Remove one before adding another.'
    if (!candidate.value) return 'Use up to 40 characters per tag.'
    add()
  }
  input.value = ''
}

defineExpose({ commit, pending: computed(() => !!input.value.trim()) })
</script>

<template>
  <div class="space-y-2">
    <div
      v-if="tags.length"
      data-tag-list
      class="flex flex-wrap gap-1.5"
    >
      <Button
        v-for="tag in tags"
        :key="tag"
        type="button"
        variant="outline"
        size="sm"
        :disabled="disabled"
        :aria-label="`Remove tag ${tag}`"
        @click="tags = tags.filter((value) => value !== tag)"
      >
        {{ tag }} <X />
      </Button>
    </div>
    <div class="flex gap-2">
      <Input
        :id="inputId"
        v-model="input"
        :list="id"
        aria-label="Find or enter a tag"
        :placeholder="existingOnly ? 'Find a tag…' : 'Find or enter a tag…'"
        :maxlength="40"
        :disabled="disabled || tags.length >= 20"
        @keydown.enter.prevent="add"
      />
      <datalist :id="id">
        <option
          v-for="tag in choices"
          :key="tag"
          :value="tag"
        />
      </datalist>
      <Button
        type="button"
        variant="outline"
        :disabled="disabled || !candidate || tags.length >= 20"
        @click="add"
      >
        <Plus /> Add
      </Button>
    </div>
  </div>
</template>
