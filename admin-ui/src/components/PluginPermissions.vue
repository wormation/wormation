<script setup lang="ts">
import { ChevronRight, Undo2 } from '@lucide/vue'
import { computed, ref } from 'vue'
import { Button } from '@/components/ui/button'
import type { PluginVersion } from '@/gen/wormation/v1/plugin_pb'
import { permissionRows, type PermissionRow } from '@/lib/pluginPermissions'

const props = defineProps<{ plugin: PluginVersion }>()
const selected = defineModel<Set<string>>({ required: true })
const previous = ref<{ selection: Set<string>; lookupsOnly: boolean }>()
const expanded = ref(new Set<string>())
const rows = computed(() => permissionRows(props.plugin))
const sections = computed(() => ({ execution: rows.value.operations, lookups: rows.value.lookups }))
const all = computed(() => [...rows.value.operations, ...rows.value.lookups])
const unavailable = computed(() => all.value.filter(row => row.unavailable).length)
const summary = computed(() => Array.from(rows.value.categories, ([name, count]) => `${name} (${count})`).join(' · '))

function count(row: PermissionRow) {
  return row.members.filter(member => selected.value.has(member.key)).length
}
function canAccept(items: PermissionRow[]) {
  return items.some(row => !row.unavailable && count(row) < row.members.length)
}
function accept(lookupsOnly: boolean) {
  previous.value = { selection: selected.value, lookupsOnly }
  const next = new Set(selected.value)
  for (const row of lookupsOnly ? rows.value.lookups : all.value) {
    if (row.unavailable) continue
    for (const member of row.members) next.add(member.key)
  }
  selected.value = next
}
function undo() {
  if (previous.value) selected.value = previous.value.selection
  previous.value = undefined
}
function toggle(members: PermissionRow['members']) {
  previous.value = undefined
  const next = new Set(selected.value)
  const clear = members.every(m => next.has(m.key))
  for (const { key } of members) {
    if (clear) next.delete(key)
    else next.add(key)
  }
  selected.value = next
}
function expand(key: string) {
  if (!expanded.value.delete(key)) expanded.value.add(key)
}
const lookupTotal = computed(() => rows.value.lookups.reduce((n, r) => n + r.members.length, 0))
const lookupCount = computed(() => rows.value.lookups.reduce((n, r) => n + count(r), 0))
</script>

<template>
  <fieldset class="min-w-0 space-y-3 text-sm">
    <legend class="font-semibold">
      Node permissions
    </legend>
    <div class="space-y-2">
      <p class="text-muted-foreground">
        {{ summary }}
      </p>
      <p
        v-if="unavailable"
        class="text-destructive"
      >
        {{ unavailable }} excluded from bulk selection. Review the reasons below.
      </p>
      <div class="flex flex-wrap items-center gap-2">
        <Button
          type="button"
          size="sm"
          variant="outline"
          :disabled="!canAccept(all)"
          @click="accept(false)"
        >
          Accept all node permissions
        </Button>
        <Button
          v-if="previous && !previous.lookupsOnly"
          type="button"
          size="sm"
          variant="ghost"
          @click="undo"
        >
          <Undo2 /> Undo
        </Button>
        <span
          role="status"
          class="text-xs tabular-nums text-muted-foreground"
        >{{ selected.size }} of {{ plugin.operations.length }} selected</span>
      </div>
    </div>
    <template
      v-for="(section, name) in sections"
      :key="name"
    >
      <div
        v-if="section.length"
        class="space-y-2"
      >
        <template v-if="name === 'lookups'">
          <h4 class="pt-2 font-semibold">
            Optional field lookups
          </h4>
          <p class="text-muted-foreground">
            Lookups let flow editors search using the selected connection. Leave these off to enter values manually.
          </p>
          <div class="flex flex-wrap items-center gap-2">
            <Button
              type="button"
              size="sm"
              variant="outline"
              :disabled="!canAccept(section)"
              @click="accept(true)"
            >
              Accept all lookups
            </Button>
            <Button
              v-if="previous?.lookupsOnly"
              type="button"
              size="sm"
              variant="ghost"
              @click="undo"
            >
              <Undo2 /> Undo
            </Button>
            <span
              role="status"
              class="text-xs tabular-nums text-muted-foreground"
            >{{ lookupCount }} of {{ lookupTotal }} selected</span>
          </div>
        </template>
        <div class="divide-y rounded-md border">
          <div
            v-for="row in section"
            :key="row.id"
            class="p-3"
          >
            <div class="flex flex-wrap items-start justify-between gap-1">
              <label class="flex min-w-0 cursor-pointer items-start gap-2 font-medium">
                <input
                  type="checkbox"
                  class="mt-0.5"
                  :checked="count(row) === row.members.length"
                  :indeterminate="count(row) > 0 && count(row) < row.members.length"
                  :disabled="row.unavailable && !count(row)"
                  @change="toggle(row.members)"
                >
                <span>
                  {{ row.title }}
                  <span v-if="row.members.length === 1">· {{ row.members[0]?.node }}</span>
                  <span
                    v-else
                    class="sr-only"
                  >{{ count(row) }} of {{ row.members.length }} nodes</span>
                </span>
              </label>
              <button
                v-if="row.members.length > 1"
                type="button"
                class="flex items-center gap-1 rounded px-1 text-xs tabular-nums text-primary hover:underline"
                :aria-label="`Show nodes for ${row.title}`"
                :aria-expanded="expanded.has(row.id)"
                @click="expand(row.id)"
              >
                {{ count(row) }} of {{ row.members.length }} nodes
                <ChevronRight
                  class="size-4"
                  :class="{ 'rotate-90': expanded.has(row.id) }"
                />
              </button>
            </div>
            <p class="mt-1 pl-6 text-xs leading-relaxed text-muted-foreground">
              {{ row.description }}
            </p>
            <div
              v-if="expanded.has(row.id)"
              class="mt-2 grid gap-1 pl-6 sm:grid-cols-2"
            >
              <label
                v-for="member in row.members"
                :key="member.key"
                class="flex cursor-pointer items-center gap-2 py-1"
              >
                <input
                  type="checkbox"
                  :checked="selected.has(member.key)"
                  :aria-label="`${row.title} · ${member.node}`"
                  @change="toggle([member])"
                >
                {{ member.node }}
              </label>
            </div>
          </div>
        </div>
      </div>
    </template>
    <details class="text-xs text-muted-foreground">
      <summary class="cursor-pointer">
        Technical details
      </summary>
      <p class="my-1">
        SHA-256: {{ plugin.digest }}
      </p>
      <p
        v-for="kind in plugin.kinds"
        :key="kind"
      >
        {{ kind }}
      </p>
    </details>
  </fieldset>
</template>
