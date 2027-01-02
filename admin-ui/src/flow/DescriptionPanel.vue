<script setup lang="ts">
import { create } from '@bufbuild/protobuf'
import { useId } from 'vue'
import RichTextBody from '@/components/RichTextBody.vue'
import RichTextEditor from '@/components/RichTextEditor.vue'
import { type NodeDescription, NodeDescriptionSchema } from '@/gen/wormation/v1/flow_pb'

const props = defineProps<{ description?: NodeDescription; readonly?: boolean }>()
const emit = defineEmits<{ change: [NodeDescription]; flush: [] }>()
const group = useId()
const choices = [
  ['hidden', 'Hidden (default)'],
  ['hover', 'On hover'],
  ['icon', 'Info icon'],
  ['sticky', 'Attached sticky note'],
] as const

function change(text: string, display = props.description?.display ?? 'hidden') {
  if (!props.readonly) emit('change', create(NodeDescriptionSchema, { text, display: text.trim() ? display : 'hidden' }))
}
</script>

<template>
  <div class="space-y-4 text-sm">
    <template v-if="readonly">
      <RichTextBody
        v-if="description?.text"
        :text="description.text"
      />
      <p v-else>
        No description.
      </p>
    </template>
    <RichTextEditor
      v-else
      label="Description"
      placeholder="Explain why this step is here…"
      mode-key="wormation.description.mode"
      :text="description?.text ?? ''"
      @update:text="change($event)"
      @flush="emit('flush')"
    />
    <fieldset
      class="space-y-1 border-t pt-3"
      :disabled="readonly || !description?.text.trim()"
    >
      <legend class="pr-2 font-medium">
        Show on canvas
      </legend>
      <label
        v-for="[value, label] in choices"
        :key="value"
        class="flex items-center gap-2 py-1 has-enabled:cursor-pointer"
      >
        <input
          type="radio"
          :name="group"
          :value="value"
          :checked="(description?.display ?? 'hidden') === value"
          class="size-4 accent-primary"
          @change="change(description?.text ?? '', value)"
        >
        {{ label }}
      </label>
    </fieldset>
    <p class="text-xs text-muted-foreground">
      Hidden affects the canvas only. Anyone who can read the flow can read this description. Keep secrets out.
    </p>
  </div>
</template>
