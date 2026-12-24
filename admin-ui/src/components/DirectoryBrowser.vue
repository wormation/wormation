<script setup lang="ts">
import { Folder } from '@lucide/vue'
import { computed, onUnmounted, ref, shallowRef, useId, watch } from 'vue'
import { Input } from '@/components/ui/input'
import { Button } from '@/components/ui/button'
import type { DirectoryProvider, FileEntry, Listing } from './directoryProvider'

const props = defineProps<{ provider: DirectoryProvider, initial?: string, files?: boolean }>()
const emit = defineEmits<{ navigate: [listing?: Listing], candidate: [entry?: FileEntry] }>()
const listing = shallowRef<Listing>()
const unavailableId = useId()
const filter = ref('')
const entries = computed(() => listing.value?.children.filter(entry =>
  entry.kind === 'directory' || (props.files && entry.name.toLowerCase().includes(filter.value.toLowerCase())),
))
const failure = ref('')
const pending = ref(false)
let active: AbortController | undefined
let last: string | undefined

async function open(key?: string) {
  active?.abort()
  const { signal } = active = new AbortController()
  last = key
  filter.value = ''
  listing.value = undefined
  emit('candidate')
  emit('navigate')
  failure.value = ''
  pending.value = true
  try {
    const result = await props.provider.list(key, signal)
    if (signal.aborted) return
    listing.value = result
    emit('navigate', result)
  } catch (e) {
    if (!signal.aborted) failure.value = e instanceof Error ? e.message : 'Cannot open directory.'
  } finally {
    if (!signal.aborted) pending.value = false
  }
}
watch(() => props.provider, () => void open(props.initial), { immediate: true })
onUnmounted(() => active?.abort())
</script>

<template>
  <div class="space-y-2">
    <nav
      class="flex flex-wrap gap-1"
      aria-label="Directory navigation"
    >
      <Button
        type="button"
        size="sm"
        variant="outline"
        @click="open()"
      >
        Locations
      </Button>
      <Button
        v-for="dir in listing?.ancestors"
        :key="dir.key"
        type="button"
        size="sm"
        variant="ghost"
        :title="dir.value"
        @click="open(dir.key)"
      >
        {{ dir.name }}
      </Button>
    </nav>
    <p
      v-if="pending"
      role="status"
    >
      Loading directories…
    </p>
    <div
      v-else-if="failure"
      role="alert"
    >
      {{ failure }}
      <Button
        type="button"
        variant="outline"
        size="sm"
        @click="open(last)"
      >
        Retry
      </Button>
    </div>
    <template v-else-if="listing">
      <p
        class="break-all font-mono text-xs"
        role="status"
      >
        {{ listing.current?.value ?? listing.current?.name ?? 'Available locations' }}
      </p>
      <Input
        v-if="files"
        v-model="filter"
        aria-label="Filter files"
        placeholder="Filter files"
      />
      <div class="max-h-52 overflow-y-auto rounded-md border p-1">
        <template
          v-for="entry in entries"
          :key="entry.key"
        >
          <Button
            v-if="entry.kind === 'directory'"
            type="button"
            variant="ghost"
            class="w-full justify-start"
            :class="!listing.current && 'h-auto whitespace-normal text-left'"
            :title="entry.value"
            @click="open(entry.key)"
          >
            <Folder />
            <span
              v-if="listing.current || !entry.value"
              class="truncate"
            >{{ entry.name }}</span>
            <span
              v-else
              class="min-w-0"
            >
              <span class="block">{{ entry.name }}</span>
              {{ ' ' }}
              <span class="block break-all font-mono text-xs text-muted-foreground">{{ entry.value }}</span>
            </span>
          </Button>
          <Button
            v-else-if="files"
            type="button"
            variant="ghost"
            class="w-full justify-start"
            @click="emit('candidate', entry)"
          >
            {{ entry.name }}
          </Button>
        </template>
        <p
          v-if="!entries?.length"
          role="status"
          class="p-2 text-muted-foreground"
        >
          {{ listing.unavailable?.length ? 'No location can be opened.' : 'No entries here.' }}
        </p>
      </div>
      <div
        v-if="listing.unavailable?.length"
        class="space-y-1 text-sm"
      >
        <div class="flex items-center justify-between gap-2">
          <p :id="unavailableId">
            Unavailable locations
          </p>
          <Button
            type="button"
            variant="outline"
            size="sm"
            @click="open(last)"
          >
            Retry
          </Button>
        </div>
        <ul
          class="max-h-40 space-y-1 overflow-y-auto"
          :aria-labelledby="unavailableId"
        >
          <li
            v-for="location in listing.unavailable"
            :key="location.path"
          >
            <span class="block whitespace-pre-wrap break-all font-mono text-xs">{{ location.path }}</span>
            <span class="text-muted-foreground">{{ location.reason }}</span>
          </li>
        </ul>
      </div>
    </template>
  </div>
</template>
