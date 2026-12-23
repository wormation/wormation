<script setup lang="ts">
import { computed, defineAsyncComponent, ref, watch } from 'vue'

import NodeEditorDialog from '@/components/NodeEditorDialog.vue'
import { Button } from '@/components/ui/button'
import { layoutJson } from '@/lib/jsonLayout'

const TableCodeEditor = defineAsyncComponent(() => import('@/tables/TableCodeEditor.vue'))

defineProps<{
  name: string; json?: boolean; busy?: boolean; error?: string
  clearable?: boolean; conflict?: boolean; missing?: boolean
}>()
const emit = defineEmits<{ close: []; save: [clear?: boolean]; reload: [] }>()
const model = defineModel<string>({ required: true })
const editor = ref<{ focus: () => void }>()
// The parent decides whether to close, so unsaved changes can be confirmed first.
const open = computed({ get: () => true, set: () => emit('close') })
// Focus the text again after a failed save disabled the clicked button.
watch(() => editor.value, (value) => value?.focus())
</script>

<template>
  <NodeEditorDialog
    v-model:open="open"
    :title="`Edit ${name}`"
    :description="json ? 'Edit the JSON value of this cell.' : 'Edit the text in this cell.'"
  >
    <template #toolbar>
      <Button
        v-if="json"
        type="button"
        size="sm"
        variant="outline"
        :disabled="busy"
        @click="model = layoutJson(model)"
      >
        Format
      </Button>
    </template>
    <TableCodeEditor
      ref="editor"
      v-model="model"
      :label="name"
      :json="json"
      expanded
      @save="emit('save')"
    />
    <p
      v-if="error"
      role="alert"
      class="max-h-32 shrink-0 overflow-auto border-t p-3 text-sm wrap-anywhere text-destructive"
    >
      {{ error }}
    </p>
    <template #actions>
      <Button
        v-if="clearable && !conflict && !missing"
        type="button"
        variant="ghost"
        class="me-auto"
        :disabled="busy"
        @click="emit('save', true)"
      >
        Clear cell
      </Button>
      <Button
        v-if="conflict && !missing"
        type="button"
        variant="outline"
        :disabled="busy"
        @click="emit('reload')"
      >
        Reload row
      </Button>
      <Button
        type="button"
        variant="outline"
        :disabled="busy"
        @click="emit('close')"
      >
        Cancel
      </Button>
      <Button
        type="button"
        :disabled="busy || conflict || missing"
        @click="emit('save')"
      >
        {{ busy ? 'Saving…' : 'Save' }}
      </Button>
    </template>
  </NodeEditorDialog>
</template>
