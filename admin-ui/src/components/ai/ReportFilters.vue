<script setup lang="ts">
import { computed, reactive, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { credentialClient as api } from '@/api/client'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { useReport, useReportQuery } from './reports'

const props = defineProps<{ inventory?: boolean }>()
const route = useRoute()
const router = useRouter()
const { text } = useReportQuery()
const { data: credentials, error } = useReport(
  () => null,
  async (signal) =>
    (await api.listCredentials({}, { signal })).credentials.filter((c) =>
      ['openAiApi', 'anthropicApi', 'ollama', 'opperApi', 'openRouterApi'].includes(c.type),
    ),
)
const date = (d: Date) => d.toISOString().slice(0, 10)
const months = Array.from({ length: 12 }, (_, i) => {
  const now = new Date()
  return date(new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth() - i - 1, 1))).slice(0, 7)
})
function fields() {
  return {
    period: text('period') || (text('start') ? 'custom' : ''),
    start: text('start'),
    end: text('end'),
    provider: text('provider'),
    credential: text('credential'),
    model: text('model'),
    flow: text('flow'),
    source: text('source'),
    sort: text('sort'),
    q: text('q'),
    lifecycle: text('lifecycle'),
    state: text('state'),
    archived: text('archived') === '1',
  }
}
const form = reactive(fields())
async function clear() {
  await router.replace({ query: {} })
  Object.assign(form, fields())
}
watch(
  () => route.fullPath,
  () => Object.assign(form, fields()),
)
const invalid = computed(
  () =>
    form.period === 'custom' &&
    (!form.start ||
      !form.end ||
      form.end < form.start ||
      Date.parse(form.end) - Date.parse(form.start) >= 93 * 86400000),
)
function apply() {
  if (invalid.value) return
  let start = '',
    end = ''
  if (form.period === 'custom') {
    start = form.start
    end = form.end
  } else if (form.period === '7' || form.period === '30') {
    const now = new Date()
    end = date(now)
    now.setUTCDate(now.getUTCDate() - Number(form.period) + 1)
    start = date(now)
  } else if (months.includes(form.period)) {
    start = `${form.period}-01`
    const last = new Date(start)
    last.setUTCMonth(last.getUTCMonth() + 1, 0)
    end = date(last)
  }
  const query = { ...form, start, end, archived: form.archived ? '1' : '', group: props.inventory ? '' : text('group') }
  void router.replace({ query: Object.fromEntries(Object.entries(query).filter(([, v]) => v)) })
}
</script>
<template>
  <form
    class="space-y-3 rounded-md border bg-muted/25 p-3 text-sm"
    @submit.prevent="apply"
  >
    <div class="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
      <label>Period (UTC)
        <select v-model="form.period">
          <option value="">This month</option>
          <option value="7">Last 7 days</option>
          <option value="30">Last 30 days</option>
          <option
            v-for="m in months"
            :key="m"
            :value="m"
          >{{ m }}</option>
          <option value="custom">Custom dates</option>
        </select>
      </label>
      <template v-if="form.period === 'custom'">
        <label>From<Input
          v-model="form.start"
          type="date"
          required
        /></label>
        <label>Through<Input
          v-model="form.end"
          type="date"
          required
        /></label>
      </template>
      <label>Provider<Input
        v-model="form.provider"
        list="ai-providers"
        placeholder="All providers"
      /></label>
      <datalist id="ai-providers">
        <option
          v-for="name in ['OpenAI', 'Anthropic', 'Gemini', 'DeepSeek', 'Opper', 'OpenRouter', 'Ollama', 'Custom']"
          :key="name"
          :value="name"
        />
      </datalist>
      <label>Credential
        <select v-model="form.credential">
          <option value="">All credentials</option>
          <option
            v-if="form.credential && !credentials?.some((c) => c.id === form.credential)"
            :value="form.credential"
          >
            Selected credential
          </option>
          <option
            v-for="c in credentials"
            :key="c.id"
            :value="c.id"
          >{{ c.name }} · {{ c.id.slice(0, 8) }}</option>
        </select>
      </label>
      <label>Sort by<select v-model="form.sort">
        <option value="">Requests</option>
        <option value="tokens">Total tokens</option>
        <option value="cost">Known spend (USD)</option>
        <option value="last">Last used</option>
      </select></label>
      <template v-if="inventory">
        <label>Search<Input
          v-model="form.q"
          placeholder="Model, key, flow or node"
          maxlength="200"
        /></label>
        <label>Lifecycle<select v-model="form.lifecycle">
          <option value="">All lifecycles</option>
          <option value="warning">Deprecated or retired</option>
          <option>Deprecated</option>
          <option>Retired</option>
          <option>Unknown</option>
        </select></label>
        <label>Reference<select v-model="form.state">
          <option value="">All references</option>
          <option value="configured">Configured</option>
          <option value="draft">Draft</option>
          <option value="published">Published</option>
          <option value="assistant">Flow assistant</option>
          <option value="history">History only</option>
          <option value="unresolved">Unresolved</option>
        </select></label>
        <label class="flex items-center gap-2 self-end py-2"><input
          v-model="form.archived"
          type="checkbox"
        > Include archived flows</label>
      </template>
      <label v-if="!inventory || form.model">Exact model ID<Input
        v-model="form.model"
        placeholder="All models"
        maxlength="200"
      /></label>
      <template v-if="!inventory">
        <label>Flow ID<Input
          v-model="form.flow"
          placeholder="All flows"
        /></label>
        <label>Source<select v-model="form.source">
          <option value="">All sources</option>
          <option value="published">Published</option>
          <option value="draft">Draft / test</option>
          <option value="preview">Agent preview</option>
          <option value="assistant">Flow assistant</option>
        </select></label>
      </template>
    </div>
    <p
      v-if="error"
      role="alert"
    >
      Credential list unavailable: {{ error }}
    </p>
    <p
      v-if="invalid"
      role="alert"
    >
      Choose a period of 1–93 days.
    </p>
    <div class="flex gap-2">
      <Button
        type="submit"
        size="sm"
        :disabled="invalid"
      >
        Apply filters
      </Button>
      <Button
        type="button"
        size="sm"
        variant="ghost"
        @click="clear"
      >
        Clear filters
      </Button>
    </div>
  </form>
</template>
<style scoped>
@reference "../../style.css";
label {
  @apply min-w-0 text-xs font-medium;
}
select,
label :deep(input:not([type='checkbox'])) {
  @apply mt-1 h-9 w-full min-w-0 rounded-md border border-input bg-background px-2 text-sm font-normal;
}
</style>
