<script setup lang="ts">
import { computed, ref } from 'vue'
import JsonTextarea from '@/components/JsonTextarea.vue'
import { Button } from '@/components/ui/button'
import type { Config } from '../schema'
import { entries } from './agentLibrary'
import AgentTools from './AgentTools.vue'
import AgentSkills from './AgentSkills.vue'

const props = defineProps<{ config: Config; nodeId: string; field: 'tools' | 'skills'; readonly?: boolean; httpCredentials?: string[] }>()
const emit = defineEmits<{ change: [value: string | Record<string, unknown>[]] }>()
const raw = computed(() => props.config[props.field])
const editing = ref(false)
const text = ref('')
const error = ref('')
const parsed = computed(() => {
  try { return { tools: entries(props.config.tools), skills: entries(props.config.skills) } }
  catch { return undefined }
})
function open() {
  text.value = typeof raw.value === 'string' ? raw.value : JSON.stringify(raw.value ?? [], null, 2)
  error.value = ''
  editing.value = true
}
function apply() {
  try {
    const rows = entries(text.value)
    emit('change', typeof raw.value === 'string' ? text.value : rows)
    editing.value = false
  } catch { error.value = 'Enter a JSON array of objects.' }
}
function change(rows: Record<string, unknown>[]) {
  if (!props.readonly) emit('change', typeof raw.value === 'string' ? JSON.stringify(rows, null, 2) : rows)
}
</script>
<template>
  <div class="grid min-w-0 gap-2 text-sm">
    <template v-if="editing">
      <pre
        v-if="readonly"
        class="whitespace-pre-wrap wrap-anywhere"
      >{{ text }}</pre>
      <JsonTextarea
        v-else
        v-model="text"
        :readonly="readonly"
        :aria-label="`${field} JSON`"
      />
      <p
        v-if="error"
        role="alert"
      >
        {{ error }}
      </p>
      <div class="flex gap-2">
        <Button
          v-if="!readonly"
          size="sm"
          @click="apply"
        >
          Apply JSON
        </Button>
        <Button
          variant="outline"
          size="sm"
          @click="editing = false"
        >
          {{ readonly ? 'Close' : 'Cancel' }}
        </Button>
      </div>
    </template>
    <template v-else>
      <p
        v-if="!parsed"
        role="alert"
      >
        Check the tools and skills JSON before editing.
      </p>
      <AgentTools
        v-else-if="field === 'tools'"
        :node-id="nodeId"
        v-bind="parsed"
        :readonly="readonly"
        :http-credentials="httpCredentials"
        @change="change"
      />
      <AgentSkills
        v-else
        v-bind="parsed"
        :readonly="readonly"
        @change="change"
      />
      <Button
        class="justify-self-start"
        variant="ghost"
        size="sm"
        @click="open"
      >
        {{ readonly ? 'View JSON' : 'Edit as JSON' }}
      </Button>
    </template>
  </div>
</template>
