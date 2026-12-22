<script setup lang="ts">
import { computed, ref, shallowRef, watch } from 'vue'
import { credentialClient as api, errorMessage } from '@/api/client'
import AiNavigation from '@/components/ai/AiNavigation.vue'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import type { AiUsageMonth } from '@/gen/wormation/v1/credential_pb'
import { useAuthStore } from '@/stores/auth'

const auth = useAuthStore()
const months = shallowRef<AiUsageMonth[]>([])
const more = ref(false)
const budget = ref<bigint>()
const amount = ref('')
const error = ref('')
const busy = ref(false)
const valid = computed(() => /^\d{1,19}$/.test(amount.value) && BigInt(amount.value) <= 9223372036854775807n)
const total = (m: AiUsageMonth) => BigInt(m.inputTokens) + BigInt(m.outputTokens)
const used = computed(() => (months.value.length ? total(months.value[0]) : 0n))
let generation = 0
async function load(action: 'refresh' | 'more' | 'save' | 'remove' = 'refresh') {
  const current = ++generation
  busy.value = true
  error.value = ''
  try {
    if (action === 'save' || action === 'remove') {
      await api.setAiBudget({
        change:
          action === 'remove'
            ? { case: 'remove', value: true }
            : { case: 'budget', value: BigInt(amount.value) },
      })
      if (current !== generation) return
    }
    const data = await api.getAiUsage({ offset: action === 'more' ? months.value.length : 0 })
    if (current !== generation) return
    months.value = action === 'more' ? [...months.value, ...data.months] : data.months
    more.value = data.more
    budget.value = data.budget
    if (action !== 'more') amount.value = data.budget?.toString() ?? ''
  } catch (e) {
    if (current === generation) error.value = errorMessage(e)
  } finally {
    if (current === generation) busy.value = false
  }
}
watch(
  () => auth.user?.tenantId,
  () => {
    months.value = []
    amount.value = ''
    budget.value = undefined
    void load()
  },
  { immediate: true },
)
</script>
<template>
  <section class="mx-auto max-w-6xl space-y-5 p-4 sm:p-6">
    <AiNavigation />
    <header class="flex items-center justify-between">
      <h1 class="text-2xl font-semibold">
        AI usage
      </h1>
      <Button
        variant="outline"
        :disabled="busy"
        @click="load()"
      >
        Refresh
      </Button>
    </header>
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
    </p>
    <template v-if="months.length">
      <div class="space-y-3 rounded-lg border p-4">
        <h2 class="font-semibold">
          Monthly token budget
        </h2>
        <p role="status">
          {{ used.toLocaleString() }} tokens used ·
          {{ budget === undefined ? 'No budget set' : `${budget.toLocaleString()} token limit` }}
        </p>
        <progress
          v-if="budget !== undefined"
          class="w-full accent-primary"
          aria-label="Token budget used"
          :max="Number(budget || 1n)"
          :value="Number(budget === 0n ? 1n : used)"
        />
        <p class="text-sm text-muted-foreground">
          The budget resets each month at midnight UTC. Requests already running can exceed it slightly.
        </p>
        <form
          v-if="auth.administrator"
          class="flex flex-wrap items-end gap-2"
          @submit.prevent="valid && load('save')"
        >
          <label class="text-sm">Monthly tokens<Input
            v-model="amount"
            inputmode="numeric"
            placeholder="Unlimited"
            maxlength="19"
          /></label>
          <Button
            type="submit"
            :disabled="busy || !valid || amount === budget?.toString()"
          >
            Save budget
          </Button>
          <Button
            v-if="budget !== undefined"
            type="button"
            variant="outline"
            :disabled="busy"
            @click="load('remove')"
          >
            Remove budget
          </Button>
          <p
            v-if="amount && !valid"
            role="alert"
            class="text-sm text-destructive"
          >
            Enter a whole number from 0 to 9223372036854775807.
          </p>
          <p
            v-if="amount === '0'"
            class="text-sm"
          >
            Zero blocks new model requests.
          </p>
        </form>
      </div>
      <div class="overflow-x-auto">
        <table class="w-full text-right text-sm tabular-nums">
          <thead>
            <tr class="border-b text-muted-foreground">
              <th class="text-left">
                Month (UTC)
              </th>
              <th>Input</th>
              <th>Output</th>
              <th>Total tokens</th>
              <th>Estimated cost (USD)</th>
            </tr>
          </thead>
          <tbody>
            <tr
              v-for="m in months"
              :key="m.month"
              class="border-b"
            >
              <th class="py-3 text-left">
                {{ m.month }}
              </th>
              <td>{{ BigInt(m.inputTokens).toLocaleString() }}</td>
              <td>{{ BigInt(m.outputTokens).toLocaleString() }}</td>
              <td>{{ total(m).toLocaleString() }}</td>
              <td>{{ (Number(m.costMicros) / 1e6).toFixed(6) }}</td>
            </tr>
          </tbody>
        </table>
      </div>
      <p class="text-sm text-muted-foreground">
        Estimates include requests with known prices only. Check your provider invoice for actual charges.
      </p>
      <Button
        v-if="more"
        variant="outline"
        :disabled="busy"
        @click="load('more')"
      >
        Older months
      </Button>
    </template>
  </section>
</template>
