<script setup lang="ts">
import { Maximize2 } from '@lucide/vue'
import { computed, ref, watch } from 'vue'
import { Button } from '@/components/ui/button'
import { useAuthStore } from '@/stores/auth'
import NodeEditorDialog from '@/components/NodeEditorDialog.vue'
import SqlSchemaTree from './SqlSchemaTree.vue'
import SqlCode from './SqlCode.vue'
import SqlExecution from './SqlExecution.vue'
import type { Dialect, SqlBrowserState } from './sql'

const props = defineProps<{
  inputId: string; nodeId?: string; label: string; example?: string; required?: boolean
  dialect: Dialect; credential?: string; namespace?: string; connectionDatabase?: string; readonly?: boolean
}>()
const model = defineModel<string>({ required: true })
const auth = useAuthStore()
const open = ref(false)
const browse = ref(false)
const draft = ref('')
const editor = ref<InstanceType<typeof SqlCode>>()
const tree = ref<InstanceType<typeof SqlSchemaTree>>()
const isDesktop = () => window.matchMedia?.('(min-width: 48rem)').matches ?? false
let desktopVisible = true
let previous: SqlBrowserState | undefined
function toggleBrowser() {
  if (tree.value) previous = tree.value.snapshot()
  browse.value = !browse.value
  if (isDesktop()) desktopVisible = browse.value
}
const hint = computed(() => `SQL is literal. ${props.example} · Bound parameters: ["{{ $json.value }}"]. ${
  { PostgreSQL: 'Positions start at $1.', 'SQL Server': 'Positions start at @P1.', Oracle: 'Positions start at :1.',
    MySQL: 'Each ? consumes the next value in order.', MariaDB: 'Each ? consumes the next value in order.' }[props.dialect]
}`)
watch([() => auth.user?.tenantId, () => auth.tenantContextStale, () => props.readonly], () => {
  open.value = false
  previous = undefined
  desktopVisible = true
}, { flush: 'sync' })
watch(() => props.credential, () => {
  previous = undefined
  desktopVisible = true
}, { flush: 'sync' })
let initial = ''
watch(open, visible => {
  if (!visible && tree.value) previous = tree.value.snapshot()
  browse.value = visible && isDesktop() && desktopVisible && !!props.credential
  draft.value = initial = visible ? model.value : ''
}, { flush: 'sync' })
function apply() {
  if (!open.value || props.readonly || auth.tenantContextStale) return
  if (draft.value !== initial) model.value = draft.value
  open.value = false
}
</script>

<template>
  <SqlCode
    v-model="model"
    :input-id="inputId"
    :label="label"
    :dialect="dialect"
    :required="required"
    :example="example"
    :readonly="readonly"
  />
  <p class="text-xs text-muted-foreground">
    {{ dialect }} · {{ hint }}
  </p>
  <Button
    v-if="!readonly"
    size="sm"
    variant="outline"
    :disabled="auth.tenantContextStale"
    @click="open = true"
  >
    <Maximize2 /> Expand editor
  </Button>
  <NodeEditorDialog
    v-if="!readonly"
    v-model:open="open"
    :title="dialect === 'SQL Server' ? 'SQL Server query' : `${dialect} SQL`"
    :description="hint"
  >
    <template #toolbar>
      <Button
        variant="outline"
        :aria-expanded="browse"
        @click="toggleBrowser"
      >
        Browse schema
      </Button>
    </template>
    <div class="flex min-h-0 flex-1 flex-col md:flex-row">
      <aside
        v-if="browse && open"
        class="max-h-[34dvh] shrink-0 overflow-auto border-r px-2 pb-2 text-sm md:max-h-none md:w-80"
      >
        <p v-if="!credential">
          Select a database credential in the inspector to browse names.
        </p>
        <SqlSchemaTree
          v-else
          :key="credential"
          ref="tree"
          :credential="credential"
          :dialect="dialect"
          :namespace="namespace"
          :connection-database="connectionDatabase"
          :previous="previous"
          @insert="editor?.insert($event)"
        />
      </aside>
      <SqlExecution
        v-if="open"
        :node-id="nodeId"
        :sql="draft"
      >
        <SqlCode
          ref="editor"
          v-model="draft"
          expanded
          :input-id="`${inputId}-expanded`"
          :label="label"
          :dialect="dialect"
          :names="tree?.names"
          :take-drop="tree?.takeDrop"
          :required="required"
          :example="example"
        />
      </SqlExecution>
    </div>
    <template #actions>
      <Button
        variant="outline"
        @click="open = false"
      >
        Cancel
      </Button>
      <Button @click="apply">
        Apply to node
      </Button>
    </template>
  </NodeEditorDialog>
</template>
