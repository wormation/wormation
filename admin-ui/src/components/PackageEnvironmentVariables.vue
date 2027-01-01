<script setup lang="ts">
import { X } from '@lucide/vue'
import { computed, ref, useId, watch } from 'vue'

import { errorMessage, versionClient } from '@/api/client'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'

const props = defineProps<{ disabled: boolean }>()
const required = defineModel<string[]>({ required: true })
const id = useId()
const reload = ref(0)
const lookup = ref<{ state: 'loading' } | { state: 'ready'; names: string[] } | { state: 'failed'; message: string }>({ state: 'loading' })
const name = ref('')
const cleanName = computed(() => name.value.trim())
const atLimit = computed(() => required.value.length >= 128)
const options = computed(() => lookup.value.state === 'ready'
  ? lookup.value.names.filter((value) => !required.value.includes(value)).map((value) => ({ value, label: value }))
  : [])
const nameError = computed(() => {
  if (!cleanName.value) return ''
  if (required.value.includes(cleanName.value)) return 'This environment variable is already required.'
  if (!/^[a-zA-Z_][a-zA-Z0-9_-]{0,63}$/.test(cleanName.value)) {
    return 'Use up to 64 letters, digits, underscores, or hyphens. Start with a letter or underscore.'
  }
  return ''
})

watch(reload, async (_, __, invalidate) => {
  const controller = new AbortController()
  invalidate(() => controller.abort())
  lookup.value = { state: 'loading' }
  try {
    const { variables } = await versionClient.listVariables({}, { signal: controller.signal })
    if (!controller.signal.aborted) {
      lookup.value = { state: 'ready', names: [...new Set(variables.map(({ name }) => name))].sort() }
    }
  } catch (failure) {
    if (!controller.signal.aborted) lookup.value = { state: 'failed', message: errorMessage(failure) }
  }
}, { immediate: true })

function add(variable: string | undefined) {
  if (!variable || props.disabled || atLimit.value || required.value.includes(variable)) return
  required.value = [...required.value, variable].sort()
}

function declare() {
  if (props.disabled || atLimit.value || !cleanName.value || nameError.value) return
  add(cleanName.value)
  name.value = ''
}
</script>

<template>
  <section
    class="space-y-2"
    :aria-labelledby="`${id}-title`"
  >
    <h2
      :id="`${id}-title`"
      class="text-sm font-medium"
    >
      Required environment variables
    </h2>
    <p
      :id="`${id}-help`"
      class="text-sm text-muted-foreground"
    >
      Add the variables your flows use in <code>$vars</code> expressions. Their values come from the
      environment you choose when testing, publishing, or installing the package.
    </p>
    <ul
      v-if="required.length"
      class="flex flex-wrap gap-2"
      aria-label="Selected environment variables"
    >
      <li
        v-for="variable in required"
        :key="variable"
        class="max-w-full"
      >
        <Button
          variant="outline"
          size="sm"
          class="max-w-full"
          :disabled="disabled"
          :aria-label="`Remove environment variable ${variable}`"
          @click="required = required.filter((value) => value !== variable)"
        >
          <code class="min-w-0 truncate">{{ variable }}</code> <X />
        </Button>
      </li>
    </ul>
    <p
      v-if="atLimit"
      class="text-sm text-muted-foreground"
    >
      A package can require up to 128 environment variables.
    </p>
    <div
      v-if="lookup.state === 'failed'"
      class="flex flex-wrap items-center gap-2"
    >
      <p
        class="text-sm text-destructive"
        role="alert"
      >
        Could not load environment variables. {{ lookup.message }}
      </p>
      <Button
        variant="outline"
        size="sm"
        :disabled="disabled"
        @click="reload += 1"
      >
        Retry
      </Button>
    </div>
    <div
      v-else
      class="flex flex-wrap items-center gap-x-3 gap-y-2"
    >
      <SimpleSelect
        :model-value="undefined"
        :options="options"
        :disabled="disabled || !options.length || atLimit"
        :placeholder="lookup.state === 'loading' ? 'Loading environment variables…' : options.length ? 'Select an environment variable…' : 'No environment variables to add'"
        aria-label="Add environment variable"
        :aria-describedby="`${id}-help`"
        class="w-full max-w-xs"
        @update:model-value="add"
      />
      <RouterLink
        :to="{ name: 'variables' }"
        class="text-sm text-primary-text hover:underline"
      >
        View environment variables
      </RouterLink>
    </div>
    <details class="text-sm">
      <summary class="cursor-pointer text-muted-foreground">
        Declare a variable to configure later
      </summary>
      <div class="mt-2 flex flex-wrap items-center gap-2">
        <Input
          v-model="name"
          class="w-full max-w-xs"
          aria-label="Environment variable name"
          :aria-invalid="!!nameError"
          :aria-describedby="nameError ? `${id}-error` : undefined"
          :disabled="disabled || atLimit"
          @keydown.enter.prevent="declare"
        />
        <Button
          variant="outline"
          size="sm"
          :disabled="disabled || atLimit || !cleanName || !!nameError"
          @click="declare"
        >
          Add name
        </Button>
      </div>
      <p
        v-if="nameError"
        :id="`${id}-error`"
        class="mt-1 text-xs text-destructive"
      >
        {{ nameError }}
      </p>
    </details>
  </section>
</template>
