<script setup lang="ts">
import { computed, onMounted, ref, useId, useTemplateRef } from 'vue'
import type { DateFormat, ExpressionFunction } from '@/gen/wormation/v1/flow_pb'
import TimezoneSelect from '@/components/TimezoneSelect.vue'
import { kindLabels } from '@/tables/values'
import { useEditorTimezone } from '../timezone'
import DateFormatReference from './DateFormatReference.vue'
import { dateRecipes, type FormatMode, type TemporalTarget } from './dateExpressions'
import { Button } from '@/components/ui/button'

const props = defineProps<{
  functions: readonly ExpressionFunction[]; symbol: string; formats: readonly DateFormat[]
  initialTab: 'All' | 'Date & time' | 'Format codes'; target?: TemporalTarget; formatMode?: FormatMode; grouping?: boolean
}>()
const emit = defineEmits<{ insert: [source: string]; format: [format: DateFormat]; close: [] }>()
const tabs = props.grouping ? ['All', 'Format codes'] as const : ['All', 'Date & time', 'Format codes'] as const
const tab = ref(props.initialTab)
const timezone = useEditorTimezone()
const zone = ref('flow')
const zoneId = useId()
const reference = useTemplateRef('reference')
const search = useTemplateRef('search')
const query = ref(props.symbol)
onMounted(() => search.value?.select())

const local = [
  ['Recipes', '15 minutes ago', '$now.sub(15, "minutes")', 'At 00:05 this returns 23:50 on the previous day in the flow time zone.'],
  ['Recipes', 'Start of the Berlin day', '$now.startOf("day", "Europe/Berlin")', 'Override the flow zone for this operation. A calendar day preserves wall time; 24 hours measures elapsed time.'],
  ['Recipes', 'First day of next month', '$now.startOf("month").add(1, "months")', 'Use the next boundary in the flow time zone as an exclusive upper limit.'],
  ['Recipes', 'Older than 30 minutes', 'diff($now, $json.createdAt, "minutes") > 30', 'Subtract the earlier timestamp from the later one. Requires createdAt.'],
  ['Recipes', 'One-time code', 'randomString(6, "digits")', 'Six random digits as text. Save the code in a field before using it twice, because every call returns a new value.'],
  ['Recipes', 'Sample 10% of items', 'randomInt(1, 100) <= 10', 'True for about one in ten items. For several branches, save randomInt(1, 100) in a field first and compare that field.'],
  ['Recipes', 'Page offsets', 'range(0, $json.total - 1, 100)', 'Returns 0, 100, 200 and so on. Requires a total above zero. Use Split Out to get one item per page.'],
  ['Recipes', 'Object to array with keys', 'mapBy(entries($json.models), merge($value.value, {"key": $value.key}))', 'Adds each key to its record. Use values($json.models) if you do not need the keys, or Split Out to get one item per entry.'],
  ['Variables', '$json', '$json', 'Current item. Use $json.name to read a field.'],
  ['Variables', '$now', '$now', 'The current date and time with the flow’s UTC offset. Use $now.toIso() for UTC. In an Internal Table date or time field, $now takes the format of that column.'],
  ['Variables', '$input', '$input', 'Input items.'],
  ['Variables', '$itemIndex', '$itemIndex', 'Zero-based item index.'],
  ['Variables', '$run', '$run.input', 'Workflow input. Use $run.id for the run ID.'],
  ['Variables', '$vars', '$vars', 'Environment variables.'],
  ['Variables', '$value and $index', 'mapBy([2, 4], $value + $index)', 'Current element and index in a collection expression. Returns [2, 5].'],
  ['Operators', 'Null fallback ??', '$json.name ?? "Guest"', 'Evaluate the fallback only for null.'],
  ['Operators', 'Arithmetic + - * / %', '2 + 3 * 4', 'Returns 14. Use + on strings to concatenate.'],
  ['Operators', 'Comparison and logic', '1 < 2 && 2 != 3', 'Compare with == != < <= > >= and combine with && || !.'],
] as const
const entries = computed(() => [
  ...local.filter(([group, title]) => !props.grouping || title === '$json' || (group === 'Operators' && !title.includes('%'))).map(([group, title, example, description]) => ({ group, title, example, description, result: '' })),
  ...props.functions.filter((f) => !['plus', 'minus'].includes(f.name)).map((f) => ({
    group: `Functions · ${f.group}`, title: f.signature + (f.resultType ? ` → ${f.resultType}` : ''),
    example: f.example, result: f.exampleResult,
    description: [f.description, f.name === 'sub' ? 'Alias: minus.' : f.name === 'add' ? 'Alias: plus.' : '',
      ...(f.parameters ?? []).flatMap((p) => p.choices.length ? [`${p.label}: ${p.choices.join(', ')}`] : [])].filter(Boolean).join(' '),
  })),
].filter((item) => Object.values(item).join(' ').toLowerCase().includes(query.value.trim().toLowerCase())))
const recipes = computed(() => dateRecipes(zone.value, props.target, props.functions, timezone.value.effective)
  .filter(item => `${item.title} ${item.example}`.toLowerCase().includes(query.value.trim().toLowerCase())))
function insertFirst() {
  if (tab.value === 'Format codes') return reference.value?.insertFirst()
  const item = tab.value === 'All' ? entries.value[0] : recipes.value[0]
  if (item?.example) emit('insert', item.example)
}
</script>

<template>
  <section
    class="min-w-0 space-y-2 rounded-md border p-2 text-xs"
    aria-label="Expression help"
  >
    <div class="flex items-center gap-2">
      <input
        ref="search"
        v-model="query"
        type="search"
        aria-label="Search expression help"
        :placeholder="tab === 'Format codes' ? 'Search, e.g. month or %M' : 'Search, e.g. 15 minutes ago'"
        class="min-w-0 flex-1 rounded border bg-background p-2"
        @keydown.enter.prevent="insertFirst"
      >
      <Button
        type="button"
        size="sm"
        variant="ghost"
        @click="emit('close')"
      >
        Close help
      </Button>
    </div>
    <div class="flex flex-wrap gap-1">
      <Button
        v-for="item in tabs"
        :key="item"
        type="button"
        size="sm"
        :variant="tab === item ? 'secondary' : 'ghost'"
        :aria-pressed="tab === item"
        @click="tab = item; query = ''; search?.focus()"
      >
        {{ item }}
      </Button>
    </div>
    <DateFormatReference
      v-if="tab === 'Format codes'"
      ref="reference"
      :formats="formats"
      :query="query"
      :mode="formatMode"
      insertable
      @insert="emit('format', $event)"
    />
    <template v-else-if="tab === 'Date & time'">
      <p v-if="target">
        <strong>{{ kindLabels[target.kind] }}</strong> · {{ target.internal ? 'Internal Table' : 'PostgreSQL suggestion' }}
      </p>
      <p v-if="target?.internal">
        <strong>Now</strong> fits this column automatically. Local values use {{ timezone.effective }}. Choose a local recipe to override the zone.
      </p>
      <p v-else>
        <strong>Now</strong> uses {{ timezone.effective }}. Use <code>$now.toIso()</code> for UTC or choose a zone for the other recipes.
      </p>
      <TimezoneSelect
        :id="zoneId"
        v-model="zone"
        :inherit="{ value: 'flow', zone: timezone.effective }"
        label="Date and time zone"
      />
      <p class="text-muted-foreground">
        Z and +00:00 mean UTC. Zoned timestamps identify an instant; Internal Tables return it in UTC.
        Local recipes omit the offset and fractional seconds. Replace <code>$now</code> with an input timestamp such as <code>$json.created_at</code>.
        A calendar day can differ from 24 hours across daylight saving changes.
        Examples use 5 March 2026 at 13:08:09 UTC. The clock updates when the flow runs.
      </p>
      <div class="max-h-52 overflow-y-auto">
        <p v-if="!recipes.length">
          No matching dates or times.
        </p>
        <div
          v-for="recipe in recipes"
          :key="recipe.title"
          class="border-t py-2"
        >
          <Button
            type="button"
            variant="outline"
            size="sm"
            class="float-right ml-2"
            :aria-label="`Insert ${recipe.title}`"
            @click="emit('insert', recipe.example)"
          >
            Insert
          </Button>
          <strong>{{ recipe.title }}</strong>
          <code class="block break-all">{{ recipe.example }}</code>
          <code class="block break-all text-muted-foreground">{{ recipe.result || 'Preview to see the result' }}</code>
        </div>
      </div>
    </template>
    <p
      v-if="tab === 'All'"
      class="text-muted-foreground"
    >
      A single <code v-pre>{{ expression }}</code> keeps its type. Adding surrounding text produces a string. ? marks optional arguments.
      Function examples use a UTC flow.
      <a
        href="/help/flows/editor#expression-help"
        target="_blank"
        rel="noopener"
        class="underline"
      >User Guide</a>
    </p>
    <div
      v-if="tab === 'All'"
      class="max-h-52 overflow-y-auto"
    >
      <p v-if="!entries.length">
        No matches. Try a function name or “minutes”.
      </p>
      <div
        v-for="(item, index) in entries"
        :key="item.title"
        class="border-t py-2"
      >
        <h4
          v-if="entries[index - 1]?.group !== item.group"
          class="mb-1 font-semibold"
        >
          {{ item.group }}
        </h4>
        <Button
          v-if="item.example"
          type="button"
          variant="outline"
          size="sm"
          class="float-right ml-2"
          :aria-label="`Insert ${item.title}`"
          @click="emit('insert', item.example)"
        >
          Insert
        </Button>
        <strong class="break-words">{{ item.title }}</strong>
        <p class="text-muted-foreground">
          {{ item.description }}
        </p>
        <code class="break-all">{{ item.example }}{{ item.result ? ` → ${item.result}` : '' }}</code>
      </div>
    </div>
  </section>
</template>
