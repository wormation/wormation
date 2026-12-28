import { computed, ref, shallowRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { errorMessage } from '@/api/client'
import type { AiReportRow, AiReportTotals, AiUsageMonth } from '@/gen/wormation/v1/credential_pb'
import { useAuthStore } from '@/stores/auth'

export const pageSize = 50
export const number = (n: string | bigint = 0n) => BigInt(n || 0).toLocaleString()
export const tokens = (t?: AiReportTotals) => BigInt(t?.inputTokens || 0) + BigInt(t?.outputTokens || 0)
export const share = (row?: AiReportTotals, total?: AiReportTotals) =>
  total?.requests ? `${((100 * Number(row?.requests ?? 0n)) / Number(total.requests)).toFixed(1)}%` : '—'
export const lastUse = (t?: AiReportTotals) => t?.lastUsed.slice(0, 16).replace('T', ' ') || '—'
export function dollars(micros: string | bigint) {
  const amount = BigInt(micros || 0)
  return `$${number(amount / 1000000n)}.${String(amount % 1000000n).padStart(6, '0')}`
}
export function usdInput(micros: bigint) {
  return `${micros / 1000000n}.${String(micros % 1000000n).padStart(6, '0')}`.replace(/\.?0+$/, '')
}
export function parseUsd(input: string): bigint | undefined {
  if (!/^\d{1,13}(?:\.\d{1,6})?$/.test(input)) return
  const [whole, fraction = ''] = input.split('.')
  const amount = BigInt(whole) * 1000000n + BigInt(fraction.padEnd(6, '0'))
  if (amount <= 9223372036854775807n) return amount
}
export function usdBalance(limit: bigint | undefined, month?: AiUsageMonth) {
  if (limit === undefined) return 'No spending limit'
  const left = limit - BigInt(month?.costMicros || 0)
  if (left < 0n) return `${dollars(-left)} over limit`
  return left ? `${dollars(left)} remaining` : 'Limit reached'
}
type Spend = AiReportTotals | AiUsageMonth
export function price(t?: Spend) {
  if (!t) return '—'
  const monthly = 'trackedRequests' in t
  const requests = monthly ? t.trackedRequests : t.requests
  const priced = monthly ? t.reported + t.estimated : t.priced
  const incomplete = monthly && t.incompleteSources
  if (!priced && !BigInt(t.costMicros || 0)) return requests || incomplete ? 'Unknown' : '—'
  return `${dollars(t.costMicros)}${incomplete || priced < requests ? ' (partial)' : ''}`
}
export function costSources(t?: Spend) {
  if (!t) return []
  const other = BigInt(t.costMicros || 0) - BigInt(t.reportedMicros || 0) - BigInt(t.estimatedMicros || 0)
  const legacy = 'priced' in t && t.priced > t.reported + t.estimated
  const parts: string[] = []
  if (t.reported) parts.push(`Reported ${dollars(t.reportedMicros)}`)
  if (t.estimated) parts.push(`Estimated ${dollars(t.estimatedMicros)}`)
  if (other || legacy) parts.push(`Source unknown ${dollars(other)}`)
  return parts
}
export function pricingCoverage(t: AiReportTotals) {
  if (!t.requests) return '—'
  const tenths = (1000n * t.priced + t.requests / 2n) / t.requests
  return `${tenths / 10n}.${tenths % 10n}%`
}
export function averageCost(t: AiReportTotals) {
  return t.priced ? dollars((BigInt(t.costMicros || 0) + t.priced / 2n) / t.priced) : '—'
}
export function sourceName(value: string) {
  switch (value) {
    case 'draft':
      return 'Draft / test'
    case 'preview':
      return 'Agent preview'
    case 'assistant':
      return 'Flow assistant'
    case 'published':
      return 'Published'
    default:
      return value
  }
}
export function modelKey(row: AiReportRow) {
  return `${row.provider}/${row.model}`
}
export function providerLabel(provider: string) {
  return provider.replace(/^(Custom|Ollama) · ([0-9a-f]{8})-.+$/, '$1 · $2')
}

export function useReportQuery() {
  const route = useRoute()
  const router = useRouter()
  const text = (name: string) => {
    const value = route.query[name]
    return typeof value === 'string' ? value : ''
  }
  const period = computed(() => ({ start: text('start'), end: text('end') }))
  const query = computed(() => ({
    ...period.value,
    provider: text('provider'),
    credentialId: text('credential'),
    model: text('model'),
    flowId: text('flow'),
    source: text('source'),
    sort: text('sort'),
    search: text('q'),
    state: text('state'),
    lifecycle: text('lifecycle'),
    archived: text('archived') === '1',
    offset: Math.min(2147483647, Math.max(0, Math.trunc(Number(text('offset'))) || 0)),
  }))
  function change(values: Record<string, string | undefined>) {
    void router.replace({ query: { ...route.query, ...values } })
  }
  function usage(row: AiReportRow) {
    return {
      path: '/ai/usage',
      query: {
        ...period.value,
        provider: row.provider,
        model: row.model,
        credential: row.credentialId || query.value.credentialId || undefined,
      },
    }
  }
  return { text, period, query, change, usage }
}

export function useReport<T>(key: () => unknown, load: (signal: AbortSignal) => Promise<T>) {
  const auth = useAuthStore()
  const revision = ref(0)
  const data = shallowRef<T>()
  const error = ref('')
  const loading = ref(false)
  watch(
    [() => auth.user?.tenantId, () => JSON.stringify(key()), revision],
    async (_, __, cleanup) => {
      const controller = new AbortController()
      cleanup(() => controller.abort())
      loading.value = true
      data.value = undefined
      error.value = ''
      try {
        const response = await load(controller.signal)
        if (!controller.signal.aborted) data.value = response
      } catch (e) {
        if (!controller.signal.aborted) error.value = errorMessage(e)
      } finally {
        if (!controller.signal.aborted) loading.value = false
      }
    },
    { immediate: true },
  )
  return { data, error, loading, refresh: () => revision.value++ }
}
