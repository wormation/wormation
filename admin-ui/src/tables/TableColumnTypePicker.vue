<script setup lang="ts">
import { Check } from '@lucide/vue'
import { useMediaQuery } from '@vueuse/core'
import { computed, nextTick, onMounted, ref, useId, useTemplateRef, watch } from 'vue'

import ItemPager from '@/components/ItemPager.vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Tabs, TabsList, TabsTrigger } from '@/components/ui/tabs'
import { choiceLabel, columnCategories, searchColumnTypes, type ColumnChoice } from '@/tables/columnTypes'
import { useFittingRows } from '@/tables/useFittingRows'

const props = defineProps<{ current: ColumnChoice }>()
const emit = defineEmits<{ select: [choice: ColumnChoice] }>()
const id = useId()
const wide = useMediaQuery('(min-width: 40rem)')
const search = useTemplateRef<HTMLElement>('search')
const list = ref<HTMLElement>()

const home = columnCategories.find(({ types }) => types.some(({ choice }) => choice === props.current)) ?? columnCategories[0]
const category = ref(home?.value ?? '')
const query = ref('')
const searching = computed(() => !!query.value.trim())
const types = computed(() => searching.value
  ? searchColumnTypes(query.value)
  : columnCategories.find(({ value }) => value === category.value)?.types ?? [])

// Each list keeps the position of one item instead of a page number, so that item
// stays in view when the page size changes.
const browseAnchor = ref(Math.max(0, home?.types.findIndex(({ choice }) => choice === props.current) ?? 0))
const searchAnchor = ref(0)
const anchor = computed({
  get: () => searching.value ? searchAnchor.value : browseAnchor.value,
  set: (index) => { (searching.value ? searchAnchor : browseAnchor).value = index },
})
const columns = computed(() => wide.value ? 2 : 1)
const rows = useFittingRows(list, () => wide.value ? 4 : 6)
const pageSize = computed(() => rows.value * columns.value)
const first = computed(() => Math.floor(anchor.value / pageSize.value) * pageSize.value)
const page = computed(() => types.value.slice(first.value, first.value + pageSize.value))

watch(query, () => { searchAnchor.value = 0 })

function browse(value: unknown) {
  if (typeof value !== 'string' || value === category.value) return
  category.value = value
  browseAnchor.value = 0
}

function focusSearch() {
  search.value?.querySelector('input')?.focus()
}

async function clear() {
  query.value = ''
  await nextTick()
  focusSearch()
}

onMounted(focusSearch)
</script>

<template>
  <div class="flex min-w-0 flex-col gap-3">
    <div
      class="flex flex-col gap-3"
      :class="{ 'max-sm:[@media(max-height:30rem)]:flex-row': !searching }"
    >
      <div
        ref="search"
        class="min-w-0 flex-1"
      >
        <Input
          v-model="query"
          type="search"
          aria-label="Search all types"
          placeholder="Search all types"
          autocomplete="off"
        />
      </div>
      <div
        v-if="searching"
        class="flex h-9 items-center justify-between gap-2"
      >
        <p
          role="status"
          class="text-sm text-muted-foreground"
        >
          {{ types.length ? `${types.length} matching ${types.length === 1 ? 'type' : 'types'}` : 'No matching types' }}
        </p>
        <Button
          type="button"
          variant="ghost"
          size="sm"
          @click="clear"
        >
          Clear search
        </Button>
      </div>
      <Tabs
        v-else-if="wide"
        :model-value="category"
        @update:model-value="browse"
      >
        <TabsList
          class="w-full"
          aria-label="Type categories"
        >
          <TabsTrigger
            v-for="tab in columnCategories"
            :id="`${id}-tab-${tab.value}`"
            :key="tab.value"
            :value="tab.value"
            :aria-controls="`${id}-panel`"
          >
            {{ tab.label }}
          </TabsTrigger>
        </TabsList>
      </Tabs>
      <SimpleSelect
        v-else
        :model-value="category"
        :options="columnCategories"
        size="default"
        aria-label="Type category"
        class="flex-1"
        @update:model-value="browse"
      />
    </div>
    <div
      :id="`${id}-panel`"
      :role="wide && !searching ? 'tabpanel' : 'group'"
      :aria-labelledby="wide && !searching ? `${id}-tab-${category}` : undefined"
      :aria-label="wide && !searching ? undefined : 'Column types'"
    >
      <div
        ref="list"
        class="grid auto-rows-[4rem] content-start gap-x-4 sm:grid-cols-2"
        :style="{ minHeight: `${rows * 4}rem` }"
      >
        <button
          v-for="(type, index) in page"
          :key="type.choice"
          type="button"
          :aria-labelledby="`${id}-name-${type.choice}`"
          :aria-describedby="`${id}-example-${type.choice}`"
          :aria-current="type.choice === current ? 'true' : undefined"
          class="flex min-w-0 items-center gap-2 rounded-md border border-transparent px-2 text-left hover:bg-muted focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring aria-[current]:border-primary/40 aria-[current]:bg-primary/10"
          @focus="anchor = first + index"
          @click="emit('select', type.choice)"
        >
          <span
            class="grid size-7 shrink-0 place-items-center rounded-sm bg-muted text-muted-foreground"
            :class="{ 'bg-primary/15 text-primary-text': type.choice === current }"
          >
            <component
              :is="type.icon"
              class="size-4"
              aria-hidden="true"
            />
          </span>
          <span class="min-w-0 flex-1">
            <span
              :id="`${id}-name-${type.choice}`"
              class="block text-sm leading-5 font-medium"
            >{{ choiceLabel(type.choice) }}</span>
            <span
              :id="`${id}-example-${type.choice}`"
              class="block text-xs leading-4 wrap-anywhere text-muted-foreground"
            ><template v-if="type.hint">{{ type.hint }}<span aria-hidden="true"> · </span><span class="sr-only">. </span></template><span class="sr-only">Example: </span><span class="font-mono">{{ type.example }}</span></span>
          </span>
          <Check
            v-if="type.choice === current"
            class="size-4 shrink-0 text-primary-text"
            aria-hidden="true"
          />
        </button>
        <p
          v-if="!types.length"
          class="self-center text-sm text-muted-foreground sm:col-span-2"
        >
          Try a type name or a word such as “website” or “exact”.
        </p>
      </div>
    </div>
    <div class="flex h-8 items-center justify-center">
      <ItemPager
        v-if="types.length > pageSize"
        :first="first"
        :rows="pageSize"
        :total="types.length"
        @update:first="anchor = $event"
      />
    </div>
  </div>
</template>
