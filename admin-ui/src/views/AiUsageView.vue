<script setup lang="ts">
import { computed, ref, shallowRef, watch } from 'vue'
import { credentialClient as api, errorMessage } from '@/api/client'
import AiNavigation from '@/components/ai/AiNavigation.vue'
import UsageDetails from '@/components/ai/UsageDetails.vue'
import { costSources, dollars, parseUsd, price, usdBalance, usdInput } from '@/components/ai/reports'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import type { AiUsageMonth } from '@/gen/wormation/v1/credential_pb'
import { useAuthStore } from '@/stores/auth'

const auth = useAuthStore()
const months = shallowRef<AiUsageMonth[]>([])
const more = ref(false)
const budget = ref<bigint>()
const amount = ref('')
const usdLimit = ref<bigint>()
const usdAmount = ref('')
const usdMicros = computed(() => parseUsd(usdAmount.value))
const spend = computed(() => BigInt(months.value[0]?.costMicros || 0))
const error = ref('')
const busy = ref(false)
const revision = ref(0)
const valid = computed(() => /^\d{1,19}$/.test(amount.value) && BigInt(amount.value) <= 9223372036854775807n)
const total = (m: AiUsageMonth) => BigInt(m.inputTokens) + BigInt(m.outputTokens)
const used = computed(() => (months.value.length ? total(months.value[0]) : 0n))
let generation = 0
async function load(action: 'refresh' | 'more' | 'save' | 'remove' | 'saveUsd' | 'removeUsd' = 'refresh') {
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
    if (action === 'saveUsd' || action === 'removeUsd') {
      if (action === 'removeUsd') {
        await api.setAiBudget({ change: { case: 'removeUsdLimit', value: true } })
      } else if (usdMicros.value !== undefined) {
        await api.setAiBudget({ change: { case: 'usdLimitMicros', value: usdMicros.value } })
      }
      if (current !== generation) return
    }
    const data = await api.getAiUsage({ offset: action === 'more' ? months.value.length : 0 })
    if (current !== generation) return
    months.value = action === 'more' ? [...months.value, ...data.months] : data.months
    more.value = data.more
    budget.value = data.budget
    usdLimit.value = data.usdLimitMicros
    if (action === 'refresh' || action === 'save' || action === 'remove') amount.value = data.budget?.toString() ?? ''
    if (action === 'refresh' || action === 'saveUsd' || action === 'removeUsd')
      usdAmount.value = data.usdLimitMicros === undefined ? '' : usdInput(data.usdLimitMicros)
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
    usdLimit.value = undefined
    usdAmount.value = ''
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
        @click="revision++; load()"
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
      <div class="grid divide-y rounded-lg border lg:grid-cols-2 lg:divide-x lg:divide-y-0">
        <div class="min-w-0 space-y-3 p-4">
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
            Both limits reset on the first day of each month at midnight UTC. Reaching either limit blocks new model work.
          </p>
          <form
            v-if="auth.administrator"
            class="flex flex-wrap items-end gap-2"
            @submit.prevent="valid && load('save')"
          >
            <label class="w-48 max-w-full text-sm">Monthly tokens<Input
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
        <div class="min-w-0 space-y-3 p-4">
          <h2 class="font-semibold">
            Monthly spending limit
          </h2>
          <p
            role="status"
            class="wrap-anywhere tabular-nums"
          >
            Known spend: {{ price(months[0]) }} · {{ usdBalance(usdLimit, months[0]) }}
          </p>
          <progress
            v-if="usdLimit !== undefined"
            class="w-full accent-primary"
            aria-label="Spending limit used"
            :aria-valuetext="`${dollars(spend)} of ${dollars(usdLimit)}`"
            :max="Number(usdLimit || 1n)"
            :value="Number(usdLimit === 0n ? 1n : spend)"
          />
          <p class="text-sm text-muted-foreground">
            Reported costs and estimates count toward the limit. Unpriced calls are excluded.
            Running requests and batches can exceed the limit.
          </p>
          <form
            v-if="auth.administrator"
            class="flex flex-wrap items-end gap-2"
            @submit.prevent="usdMicros !== undefined && load('saveUsd')"
          >
            <label class="w-48 max-w-full text-sm">Monthly USD<Input
              v-model="usdAmount"
              inputmode="decimal"
              placeholder="Unlimited"
              maxlength="21"
            /></label>
            <Button
              type="submit"
              :disabled="busy || usdMicros === undefined || usdMicros === usdLimit"
            >
              Save limit
            </Button>
            <Button
              v-if="usdLimit !== undefined"
              type="button"
              variant="outline"
              :disabled="busy"
              @click="load('removeUsd')"
            >
              Remove limit
            </Button>
            <p
              v-if="usdAmount && usdMicros === undefined"
              role="alert"
              class="text-sm text-destructive"
            >
              Enter 0 to 9223372036854.775807 USD with up to six decimal places.
            </p>
            <p
              v-if="usdMicros === 0n"
              role="alert"
              class="text-sm text-destructive"
            >
              Zero blocks new model requests.
            </p>
          </form>
        </div>
      </div>
      <UsageDetails :revision="revision" />
      <h2 class="text-lg font-semibold">
        Monthly history
      </h2>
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
              <th>Known spend (USD)</th>
              <th>Cost source</th>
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
              <td>{{ price(m) }}</td>
              <td>{{ costSources(m).join(' · ') || '—' }}</td>
            </tr>
          </tbody>
        </table>
      </div>
      <p class="text-sm text-muted-foreground">
        Earlier records may lack cost sources. Check your provider invoice for final charges.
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
<style scoped>
progress {
  display: block;
  appearance: none;
  height: 0.375rem;
  border: none;
  border-radius: 0.25rem;
  overflow: hidden;
  background: var(--muted);
}
progress::-webkit-progress-bar {
  background: var(--muted);
}
progress::-webkit-progress-value {
  background: var(--primary);
}
progress::-moz-progress-bar {
  background: var(--primary);
}
</style>
