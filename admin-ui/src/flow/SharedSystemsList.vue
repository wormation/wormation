<script setup lang="ts">
import { ArrowRight, ChevronDown, Workflow, X } from '@lucide/vue'
import type { RouteLocationRaw } from 'vue-router'
import DataFlowIcon from './DataFlowIcon.vue'
import { endpointHint, pluginLabel, serviceName, systemKind } from './dataFlowMap'
import { summary, type SharedResource, type SharedSystem, type SharedUse } from './sharedSystems'
import type { DataFlowContact, DataFlowGraph } from '@/gen/wormation/v1/flow_pb'

defineProps<{
  systems: SharedSystem[]
  selected: string
  resource: string
  /** Show only what this flow uses. */
  flow?: DataFlowGraph
  link: (flow: DataFlowGraph, node: string) => RouteLocationRaw
}>()
const emit = defineEmits<{
  system: [key: string]
  resource: [key: string]
  open: [flow: DataFlowGraph]
  inspect: [flow: DataFlowGraph, contact: DataFlowContact]
  clear: []
}>()

const roles = { write: 'Writes', read: 'Reads', request: 'Sends requests', other: 'Uses' }
const order = Object.keys(roles)

function sorted(resource: SharedResource) {
  return [...resource.uses].sort((a, b) => order.indexOf(a.direction) - order.indexOf(b.direction))
}

function verb({ direction, contact }: SharedUse) {
  if (contact.role === 'event') return 'Triggered by'
  return contact.role === 'tool' ? 'Agent tool' : roles[direction]
}

function notes({ contact }: SharedUse, system: SharedSystem) {
  return [
    // The node name often repeats the operation.
    contact.operation !== 'Uses' && contact.role !== 'tool' && contact.role !== 'event' && contact.operation,
    system.connections.length > 1 && contact.connectionName,
    contact.plugin && pluginLabel(contact.plugin),
    !endpointHint(contact) && contact.status,
  ].filter(Boolean).join(' · ')
}
</script>

<template>
  <section
    aria-label="Shared systems"
    class="flex min-h-32 flex-1 flex-col overflow-hidden rounded-xl border bg-card text-card-foreground"
  >
    <div class="flex items-center gap-2 border-b bg-muted/50 px-3 py-2 text-sm">
      <h2 class="min-w-0 font-semibold wrap-anywhere">
        {{ flow ? `Systems used by ${flow.name}` : 'Systems' }} ({{ systems.length }})
      </h2>
      <template v-if="flow">
        <button
          class="ml-auto shrink-0 underline underline-offset-4"
          @click="emit('open', flow)"
        >
          Show flow
        </button>
        <button
          aria-label="Clear flow selection"
          class="rounded p-1 hover:bg-muted"
          @click="emit('clear')"
        >
          <X class="size-4" />
        </button>
      </template>
    </div>
    <ul class="divide-y overflow-y-auto text-sm">
      <li
        v-for="system in systems"
        :key="system.key"
        :class="{ 'bg-primary/5': selected === system.key }"
      >
        <button
          class="flex w-full items-start gap-2.5 p-3 text-left hover:bg-muted/40"
          :aria-expanded="selected === system.key"
          @click="emit('system', selected === system.key ? '' : system.key)"
        >
          <DataFlowIcon
            :kind="systemKind(system.contact)"
            :service="serviceName(system.contact)"
            class="size-7"
          />
          <span class="min-w-0 flex-1 wrap-anywhere">
            <span class="block font-medium">{{ system.title }}</span>
            <span
              v-if="system.service"
              class="block text-xs text-muted-foreground"
            >{{ system.service }}</span>
            <span class="block text-xs">
              {{ system.flows.size }} {{ system.flows.size === 1 ? 'flow' : 'flows' }} · {{ summary(system) }}
            </span>
          </span>
          <ChevronDown
            class="mt-1 size-4 shrink-0"
            :class="{ 'rotate-180': selected === system.key }"
          />
        </button>
        <div
          v-if="selected === system.key"
          class="space-y-3 px-3 pb-3 wrap-anywhere"
        >
          <p
            v-if="system.contact.endpoint || system.connections.length > 1"
            class="text-xs text-muted-foreground"
          >
            {{ system.contact.endpoint }}
            <span
              v-if="system.connections.length > 1"
              class="block"
            >{{ system.connections.length }} connections lead here: {{ system.connections.join(', ') }}</span>
          </p>
          <div
            v-for="item in system.resources"
            :key="item.key || `${item.kind}:${item.name}`"
            class="space-y-1 rounded-lg border bg-card p-2"
          >
            <component
              :is="item.key ? 'button' : 'div'"
              v-if="item.name"
              class="flex w-full flex-wrap items-center gap-x-2 gap-y-1 rounded text-left"
              :class="{ 'hover:underline': item.key }"
              :aria-pressed="item.key ? resource === item.key : undefined"
              @click="item.key && emit('resource', resource === item.key ? '' : item.key)"
            >
              <span :class="item.key ? 'font-medium' : 'text-muted-foreground'">{{ item.name }}</span>
              <span
                v-if="item.key"
                class="text-xs text-muted-foreground"
              >{{ item.flows > 1 ? `Same ${item.kind} in ${item.flows} flows` : item.kind }}</span>
              <span
                v-if="item.writers > 1"
                class="rounded border px-1.5 py-0.5 text-xs font-medium"
              >Several writers</span>
              <span
                v-if="item.key && resource === item.key"
                class="ml-auto text-xs font-medium"
              >Highlighted</span>
            </component>
            <ul class="space-y-1.5">
              <li
                v-for="(use, index) in sorted(item)"
                :key="index"
                class="grid grid-cols-[1fr_auto] gap-x-2 text-xs leading-5"
              >
                <button
                  class="flex items-start gap-1.5 text-left hover:underline"
                  @click="emit('open', use.flow)"
                >
                  <Workflow class="mt-0.5 size-3.5 shrink-0 text-[var(--primary-text)]" />
                  <span><span class="text-muted-foreground">{{ verb(use) }} · </span>{{ use.flow.name }}{{ use.flow.active ? '' : ' · Inactive' }}</span>
                </button>
                <RouterLink
                  class="underline"
                  :aria-label="`Open node ${use.contact.nodeName}`"
                  :to="link(use.flow, use.contact.nodeId)"
                >
                  Open node
                </RouterLink>
                <button
                  class="col-span-2 flex items-center gap-1 pl-5 text-left text-muted-foreground hover:underline"
                  @click="emit('inspect', use.flow, use.contact)"
                >
                  {{ [use.contact.nodeName, notes(use, system)].filter(Boolean).join(' · ') }}
                  <ArrowRight class="size-3 shrink-0" />
                </button>
              </li>
            </ul>
          </div>
          <p
            v-if="system.flows.size > 1"
            class="text-xs text-muted-foreground"
          >
            Sharing a system does not prove that these flows exchange the same records.
          </p>
        </div>
      </li>
    </ul>
  </section>
</template>
