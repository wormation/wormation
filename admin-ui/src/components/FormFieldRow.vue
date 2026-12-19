<script setup lang="ts">
import { computed } from 'vue'

const props = defineProps<{
  inputId: string
  label?: string
  required?: boolean
  description?: string
  error?: string
  inline?: boolean
}>()
const emit = defineEmits<{ leave: [] }>()
const control = computed(() => ({
  'aria-describedby': [
    props.description && `${props.inputId}-help`,
    props.error && `${props.inputId}-error`,
  ].filter(Boolean).join(' ') || undefined,
  'aria-required': props.required || undefined,
  'aria-invalid': props.error ? true : undefined,
}))

function leave(event: FocusEvent) {
  if (event.currentTarget instanceof HTMLElement && event.relatedTarget instanceof Node
    && event.currentTarget.contains(event.relatedTarget)) return
  emit('leave')
}
</script>

<template>
  <div
    class="flex min-w-0 flex-col gap-1"
    @focusout="leave"
  >
    <div :class="inline ? 'flex flex-row-reverse items-center justify-end gap-2' : 'contents'">
      <label
        v-if="label"
        :for="inputId"
        class="text-sm font-medium wrap-anywhere"
      >{{ label }}<span
        v-if="required"
        aria-hidden="true"
        class="ms-1 text-destructive"
      >*</span></label>
      <slot :control="control" />
    </div>
    <p
      v-if="description"
      :id="`${inputId}-help`"
      class="text-xs font-normal text-muted-foreground wrap-anywhere"
    >
      {{ description }}
    </p>
    <p
      v-if="error"
      :id="`${inputId}-error`"
      role="alert"
      class="text-xs font-normal text-destructive wrap-anywhere"
    >
      {{ error }}
    </p>
  </div>
</template>
