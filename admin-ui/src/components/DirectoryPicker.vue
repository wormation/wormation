<script setup lang="ts">
import { nextTick, ref, useId, watch } from 'vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import DirectoryBrowser from './DirectoryBrowser.vue'
import type { DirectoryProvider } from './directoryProvider'

const props = defineProps<{
  provider: DirectoryProvider, label: string, disabled?: boolean, required?: boolean,
  placeholder?: string, errorId?: string, browseDisabled?: boolean, inputId?: string
}>()
const standaloneId = useId()
const value = defineModel<string>({ required: true })
const browsing = defineModel<boolean>('browsing', { default: false })
const container = ref<HTMLElement>()
const candidate = ref<string>()
function close(confirm = false) {
  if (!browsing.value) return
  if (confirm && candidate.value !== undefined) value.value = candidate.value
  browsing.value = false
  candidate.value = undefined
  void nextTick(() => container.value?.querySelector<HTMLElement>(confirm ? 'input' : 'button')?.focus())
}
watch(() => [props.provider, props.disabled, props.browseDisabled], () => close())
defineExpose({ cancel: () => close() })
</script>

<template>
  <div
    ref="container"
    class="min-w-0 space-y-2"
    @keydown.esc="browsing && ($event.stopPropagation(), close())"
  >
    <div class="flex items-end gap-2">
      <div class="min-w-0 flex-1 space-y-1.5">
        <label
          v-if="!inputId"
          :for="standaloneId"
        >{{ label }}</label>
        <Input
          :id="inputId ?? standaloneId"
          v-model="value"
          :disabled="disabled || browsing"
          :required="required"
          :placeholder="placeholder"
          :aria-invalid="!!errorId"
          :aria-describedby="errorId"
        />
      </div>
      <Button
        type="button"
        variant="outline"
        :disabled="disabled || browseDisabled || browsing"
        @click="browsing = true"
      >
        Browse…
      </Button>
    </div>
    <div
      v-if="browsing"
      class="space-y-3 rounded-lg border p-3"
    >
      <DirectoryBrowser
        :initial="provider.start(value)"
        :provider="provider"
        @navigate="candidate = $event?.current?.value"
      />
      <div class="flex justify-end gap-2">
        <Button
          type="button"
          variant="ghost"
          @click="close()"
        >
          Cancel
        </Button>
        <Button
          type="button"
          :disabled="candidate === undefined"
          @click="close(true)"
        >
          Use this directory
        </Button>
      </div>
    </div>
  </div>
</template>
