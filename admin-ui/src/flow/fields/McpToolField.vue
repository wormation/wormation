<script setup lang="ts">
import { computed, ref, shallowRef, watch } from 'vue'

import { credentialClient, errorMessage } from '@/api/client'
import { Button } from '@/components/ui/button'
import { entries } from './agentLibrary'
import { type McpTool, pinnedTool, sameContract, withRequired } from './mcpTool'
import SearchableSelect from './SearchableSelect.vue'

const props = defineProps<{ inputId: string; credential?: string; tool: unknown; arguments: unknown; readonly?: boolean }>()
const emit = defineEmits<{ change: [patch: { tool?: McpTool; arguments?: string }] }>()
const pinned = computed(() => pinnedTool(props.tool))
const found = shallowRef<McpTool[]>()
const loading = ref(false)
const error = ref('')
const current = computed(() => found.value?.find(tool => tool.name === pinned.value?.name))
const changed = computed(() => pinned.value && found.value
  ? !current.value ? 'missing' : sameContract(pinned.value, current.value) ? '' : 'changed' : '')
const required = computed(() => pinned.value && withRequired(props.arguments, pinned.value.schema))

watch(() => props.credential, () => { found.value = undefined; loading.value = false; error.value = '' })

async function discover() {
  const credentialId = props.credential
  if (!credentialId || loading.value) return
  loading.value = true
  error.value = ''
  try {
    const { toolsJson } = await credentialClient.discoverMcpTools({ credentialId })
    if (props.credential !== credentialId) return
    found.value = entries(toolsJson).flatMap(entry => pinnedTool(entry) ?? [])
      .filter(tool => tool.schema.type === 'object')
  } catch (failure) {
    if (props.credential === credentialId) error.value = errorMessage(failure)
  } finally {
    if (props.credential === credentialId) loading.value = false
  }
}

function choose(name?: string) {
  const tool = found.value?.find(entry => entry.name === name)
  if (!tool) return
  const empty = !props.arguments || (typeof props.arguments === 'string' && /^\s*(\{\s*\})?\s*$/.test(props.arguments))
  const template = empty ? withRequired('{}', tool.schema) : undefined
  emit('change', { tool, ...(template && { arguments: template }) })
}
</script>

<template>
  <div class="grid min-w-0 gap-2 text-sm">
    <div class="flex items-start justify-between gap-2">
      <strong
        :id="found?.length ? undefined : inputId"
        class="min-w-0 wrap-anywhere"
      >{{ pinned?.name ?? 'No tool selected' }}</strong>
      <Button
        v-if="!readonly"
        type="button"
        variant="outline"
        size="sm"
        :disabled="!credential || loading"
        @click="discover"
      >
        {{ loading ? 'Loading…' : 'Find tools' }}
      </Button>
    </div>
    <SearchableSelect
      v-if="found?.length && !readonly"
      :id="inputId"
      label="Tool"
      placeholder="Choose a tool"
      :model-value="current?.name"
      :options="found.map(tool => ({ value: tool.name, label: tool.name, aliases: [tool.description] }))"
      @update:model-value="choose"
    />
    <p
      v-else-if="found"
      role="status"
      class="text-xs text-muted-foreground"
    >
      The server lists no tools with object parameters.
    </p>
    <template v-if="pinned">
      <p class="text-xs wrap-anywhere text-muted-foreground">
        {{ pinned.description }}
      </p>
      <p class="text-xs text-muted-foreground">
        {{ pinned.readOnlyHint ? 'The server marks this tool as read-only.' : 'The server does not mark this tool as read-only.' }}
        This hint comes from the server and is not verified.
      </p>
      <div
        v-if="changed"
        role="status"
        class="grid justify-items-start gap-1 text-xs text-destructive"
      >
        {{ changed === 'missing' ? 'The server no longer lists this tool.' : 'The server changed this tool. Published flows keep the saved definition.' }}
        <Button
          v-if="changed === 'changed' && !readonly"
          type="button"
          variant="outline"
          size="sm"
          @click="choose(pinned.name)"
        >
          Use the new definition
        </Button>
      </div>
      <details class="min-w-0 text-xs">
        <summary>Input schema</summary>
        <pre class="max-h-60 overflow-auto whitespace-pre-wrap">{{ JSON.stringify(pinned.schema, null, 2) }}</pre>
      </details>
      <Button
        v-if="required && !readonly"
        type="button"
        variant="outline"
        size="sm"
        class="justify-self-start"
        @click="emit('change', { arguments: required })"
      >
        Add required arguments
      </Button>
    </template>
    <p
      v-if="error"
      role="alert"
      class="text-xs text-destructive"
    >
      {{ error }}
    </p>
  </div>
</template>
