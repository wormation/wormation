<script setup lang="ts">
import { Search } from '@lucide/vue'
import { useTemplateRef } from 'vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Table, TableBody, TableEmpty, TableHead, TableHeader, TableRow } from '@/components/ui/table'
import AiNavigation from './AiNavigation.vue'

defineProps<{
  title: string
  placeholder: string
  searchLabel: string
  columns: string[]
  pending: boolean
  error: string
  empty: boolean
  emptyMessage: string
  filtered: boolean
}>()
defineEmits<{ clear: []; retry: [] }>()
const search = defineModel<string>({ required: true })
const directory = useTemplateRef('directory')
const heading = useTemplateRef('heading')
function focusRow(id?: string) {
  const links = directory.value?.querySelectorAll<HTMLAnchorElement>('a[data-resource-id], a[data-folder-id]')
  const link = Array.from(links ?? []).find(el => id && (el.dataset.resourceId ?? el.dataset.folderId) === id)
  const target = link ?? heading.value
  target?.focus()
}
defineExpose({ focusRow })
</script>

<template>
  <section
    ref="directory"
    class="p-5"
  >
    <AiNavigation class="mb-4" />
    <header class="mb-4 flex flex-wrap items-center justify-between gap-3">
      <h1
        ref="heading"
        tabindex="-1"
        class="rounded-sm text-2xl font-semibold focus-visible:ring-2 focus-visible:ring-ring"
      >
        {{ title }}
      </h1>
      <slot name="action" />
    </header>
    <div class="mb-3 flex flex-wrap items-center justify-between gap-3 rounded-lg border bg-muted/25 p-3">
      <div class="relative w-full sm:max-w-sm">
        <Search
          aria-hidden="true"
          class="pointer-events-none absolute start-2.5 top-1/2 size-4 -translate-y-1/2 text-muted-foreground"
        />
        <Input
          v-model="search"
          type="search"
          class="ps-8"
          :placeholder="placeholder"
          :aria-label="searchLabel"
        />
      </div>
      <slot name="filters" />
    </div>
    <div
      v-if="error"
      role="alert"
      class="mb-3 flex flex-wrap items-center gap-2 text-sm text-destructive"
    >
      {{ error }}
      <Button
        size="sm"
        variant="outline"
        :disabled="pending"
        @click="$emit('retry')"
      >
        Reload list
      </Button>
    </div>
    <slot name="location" />
    <Table
      :aria-label="title"
      :aria-busy="pending"
      class="max-md:table-fixed"
    >
      <TableHeader class="max-md:sr-only">
        <TableRow>
          <TableHead>Name</TableHead>
          <TableHead
            v-for="column in columns"
            :key="column"
          >
            {{ column }}
          </TableHead>
          <TableHead class="w-12">
            <span class="sr-only">Actions</span>
          </TableHead>
        </TableRow>
      </TableHeader>
      <TableBody>
        <TableEmpty
          v-if="empty && !error"
          :colspan="columns.length + 2"
          class="text-center whitespace-normal text-muted-foreground"
        >
          <div role="status">
            {{ pending ? `Loading ${title}…` : filtered ? 'No matching results.' : emptyMessage }}
            <Button
              v-if="filtered && !pending"
              size="sm"
              variant="link"
              @click="$emit('clear')"
            >
              Clear filters
            </Button>
          </div>
        </TableEmpty>
        <slot />
      </TableBody>
    </Table>
    <slot name="footer" />
  </section>
</template>
