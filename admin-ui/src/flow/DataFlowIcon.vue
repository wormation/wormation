<script setup lang="ts">
import { Bot, Database, Folder, GitBranch, Globe, Mail, Puzzle, Radio, Server, Table2, Workflow } from '@lucide/vue'
import { computed } from 'vue'
import { findNodeIcon } from '@/lib/icons'
import type { SystemKind } from './dataFlowMap'

const props = defineProps<{ kind: SystemKind, service?: string }>()
const icons = { system: Server, plugin: Puzzle, step: GitBranch, flow: Workflow, server: Server, ai: Bot, internal: Table2, database: Database, api: Globe, mail: Mail, files: Folder, broker: Radio }
const icon = computed(() => {
  const name = props.service?.toLowerCase()
  return (name && findNodeIcon(`brand:${name}`)) || icons[props.kind]
})
</script>

<template>
  <span
    class="system-icon grid shrink-0 place-items-center rounded-[28%]"
    :data-kind="kind"
    aria-hidden="true"
  >
    <component
      :is="icon"
      class="size-[60%]"
    />
  </span>
</template>

<style scoped>
.system-icon {
  --tone: var(--primary-text);
  color: color-mix(in srgb, var(--tone) 78%, var(--foreground));
  background-color: color-mix(in srgb, var(--tone) 13%, var(--card));
}
[data-kind="database"] { --tone: #3881df; }
[data-kind="broker"] { --tone: #9960db; }
[data-kind="files"] { --tone: #d78a1c; }
[data-kind="mail"] { --tone: #ec6362; }
[data-kind="plugin"] { --tone: #5270dd; }
[data-kind="ai"] { --tone: #b0559e; }
[data-kind="internal"] { --tone: #2f9e8f; }
[data-kind="step"] { --tone: var(--muted-foreground); }
</style>
