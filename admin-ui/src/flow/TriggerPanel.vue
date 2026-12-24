<script setup lang="ts">
import { useIntervalFn, useTimeoutPoll } from '@vueuse/core'
import { computed, onUnmounted, ref, watch } from 'vue'
import { toast } from 'vue-sonner'

import { errorMessage, flowClient } from '@/api/client'
import { notifyError } from '@/lib/errorNotifications'
import { Button } from '@/components/ui/button'
import WebhookProtectionBadge from '@/flow/WebhookProtectionBadge.vue'
import { webhookAllowlistChanged, webhookAuthentication, webhookAuthenticationChanged, webhookUrl } from '@/flow/webhooks'
import { EventPollOutcome, EventStreamProblem, EventStreamStatus, type Flow, type GetFlowTriggersResponse } from '@/gen/wormation/v1/flow_pb'

const props = defineProps<{
  flowId: string
  nodeId: string
  kind: 'trigger.webhook' | 'trigger.cron' | 'trigger.githubIssues' | 'callback' | 'poll'
  nodeType: string
  savedSnapshot: string
  active: boolean
  publishedVersion: bigint
  config: Record<string, unknown>
  buildDraft: () => Flow
}>()
const emit = defineEmits<{ run: [id: string] }>()
const saved = ref<GetFlowTriggersResponse>()
const infoError = ref('')
const listener = ref<{ id: string; url: string }>()
const starting = ref(false)
const controller = new AbortController()
let statusRequest: AbortController | undefined
const registration = computed(() => saved.value?.registrations.find(({ nodeId }) => nodeId === props.nodeId))
const webhook = computed(() => {
  const expected = props.kind === 'trigger.githubIssues' ? 'github_issues' : 'webhook'
  return registration.value?.kind === expected ? registration.value.webhook : undefined
})
const productionUrl = computed(() => webhook.value ? webhookUrl(webhook.value) : '')
const authenticationChanged = computed(() => props.kind === 'trigger.webhook' && !!webhook.value
  && webhookAuthenticationChanged(webhook.value, props.config))
const allowlistChanged = computed(() => props.kind === 'trigger.webhook' && !!webhook.value
  && webhookAllowlistChanged(webhook.value, props.config))
const nextFire = computed(() => {
  const time = registration.value?.nextFireAt
  return time ? new Date(time).toLocaleString() : ''
})
const health = computed(() =>
  `trigger.${registration.value?.kind}` === props.nodeType ? registration.value?.pollHealth : undefined,
)
const pollOutcome = computed(() => {
  const current = health.value
  switch (current?.outcome) {
    case EventPollOutcome.NO_RUNS: return 'Succeeded · no new runs'
    case EventPollOutcome.RUNS_ENQUEUED: return 'Succeeded · runs enqueued'
    case EventPollOutcome.SOURCE_ERROR: return 'Failed · could not read the event source'
    case EventPollOutcome.TIMED_OUT: return 'Failed · poll timed out'
    default: return current?.previouslyPolled ? 'No outcome reported' : 'No completed poll yet'
  }
})
const stream = computed(() =>
  `trigger.${registration.value?.kind}` === props.nodeType ? registration.value?.streamHealth : undefined,
)
const streamStatus = computed(() => {
  switch (stream.value?.status) {
    case EventStreamStatus.WAITING: return 'Waiting · no worker has a free connection'
    case EventStreamStatus.CONNECTING: return 'Connecting'
    case EventStreamStatus.CONNECTED: return 'Connected'
    case EventStreamStatus.RECONNECTING: return 'Reconnecting'
    case EventStreamStatus.FAILED: return 'Failed · trying again later'
    case EventStreamStatus.STOPPED: return 'Stopped'
    default: return 'Unknown'
  }
})
const streamProblem = computed(() => {
  const code = stream.value?.httpStatus ? ` (HTTP ${stream.value.httpStatus})` : ''
  if (stream.value?.status === EventStreamStatus.STOPPED) {
    return 'The server asked not to reconnect (HTTP 204). Deactivate and activate the flow to try again.'
  }
  switch (stream.value?.problem) {
    case EventStreamProblem.CREDENTIAL: return `The sign-in failed${code}. Check the credential. The next attempt follows after 5 minutes.`
    case EventStreamProblem.ADDRESS: return 'The URL is invalid or blocked by the network policy.'
    case EventStreamProblem.NETWORK: return 'The connection failed or was interrupted.'
    case EventStreamProblem.RESPONSE: return `The server did not return an event stream${code}. Redirects are not followed.`
    case EventStreamProblem.ENDED: return 'The server closed the connection.'
    default: return ''
  }
})
const deliveryHealth = computed(() => registration.value?.deliveryHealth)
const deliveryOutcome = computed(() => {
  switch (deliveryHealth.value?.outcome) {
    case 'enqueued': return 'Run enqueued'
    case 'duplicate': return 'Duplicate delivery'
    case 'ignored': return 'Ignored delivery'
    case 'denied': return props.nodeType.startsWith('devlink.')
      ? 'Blocked · check the linked plugin and this node’s settings'
      : 'Blocked · enable the plugin version and approve callback-trigger'
    default: return props.kind === 'callback' ? 'No matching delivery yet' : 'No verified delivery yet'
  }
})

async function loadStatus() {
  statusRequest?.abort()
  const request = new AbortController()
  statusRequest = request
  try {
    const response = await flowClient.getFlowTriggers({ flowId: props.flowId }, { signal: request.signal })
    if (request.signal.aborted) return
    saved.value = response
    infoError.value = ''
  } catch (error) {
    if (!request.signal.aborted) infoError.value = errorMessage(error)
  } finally {
    if (statusRequest === request) statusRequest = undefined
  }
}

watch(() => [props.savedSnapshot, props.active, props.publishedVersion], () => {
  saved.value = undefined
  void loadStatus()
}, { immediate: true })
useIntervalFn(() => {
  if (!statusRequest) void loadStatus()
}, 5000, { immediate: props.kind !== 'trigger.webhook' })

function displayTime(value: string) {
  return value ? new Date(value).toLocaleString() : '—'
}

const poll = useTimeoutPoll(async () => {
  const active = listener.value
  if (!active) return
  try {
    const { runId } = await flowClient.getWebhookListener({ listenerId: active.id }, { signal: controller.signal })
    if (listener.value !== active || !runId) return
    listener.value = undefined
    poll.pause()
    emit('run', runId)
  } catch (error) {
    if (listener.value !== active) return
    listener.value = undefined
    poll.pause()
    if (!controller.signal.aborted) notifyError('Webhook listener ended', { error })
  }
}, 750, { immediate: false })

async function startListening() {
  starting.value = true
  try {
    const { listenerId, path } = await flowClient.listenForWebhook({
      flowId: props.flowId,
      nodeId: props.nodeId,
      draft: props.buildDraft(),
    }, { signal: controller.signal })
    if (controller.signal.aborted) {
      await flowClient.cancelWebhookListener({ listenerId })
      return
    }
    listener.value = { id: listenerId, url: new URL(path, window.location.origin).href }
    poll.resume()
  } catch (error) {
    if (!controller.signal.aborted) notifyError('Could not start the webhook listener', { error })
  } finally {
    starting.value = false
  }
}

async function stopListening() {
  const active = listener.value
  listener.value = undefined
  poll.pause()
  if (!active) return
  try {
    await flowClient.cancelWebhookListener({ listenerId: active.id })
  } catch (error) {
    if (!controller.signal.aborted) notifyError('Could not stop the webhook listener', { error })
  }
}

onUnmounted(() => {
  controller.abort()
  statusRequest?.abort()
  void stopListening()
})

async function copy(url: string) {
  try {
    await navigator.clipboard.writeText(url)
    toast.success('URL copied')
  } catch {
    notifyError('Could not copy the URL', { message: 'Check whether this browser allows clipboard access.' })
  }
}

</script>

<template>
  <section class="mt-4 space-y-3 border-t pt-3 text-sm">
    <p
      v-if="infoError"
      class="text-destructive"
    >
      {{ infoError }}
    </p>
    <template v-if="kind === 'trigger.webhook' || kind === 'trigger.githubIssues'">
      <div v-if="productionUrl">
        <p class="font-medium">
          Production URL
        </p>
        <p class="break-all text-muted-foreground">
          {{ productionUrl }}
        </p>
        <Button
          variant="outline"
          size="sm"
          class="mt-1"
          @click="copy(productionUrl)"
        >
          Copy production URL
        </Button>
        <p
          v-if="webhook"
          class="mt-2 flex flex-wrap items-center gap-2"
        >
          <WebhookProtectionBadge :protection="webhook.protection" />
          <span class="text-muted-foreground">{{ webhookAuthentication(webhook) }}</span>
        </p>
        <p
          v-if="authenticationChanged"
          class="mt-1 text-muted-foreground"
        >
          The draft uses different authentication. It applies after you publish the flow.
        </p>
        <p
          v-if="allowlistChanged"
          class="mt-1 text-muted-foreground"
        >
          The draft allows different IP addresses. The change applies after you publish the flow.
        </p>
      </div>
      <p
        v-else
        class="text-muted-foreground"
      >
        Publish and activate this trigger to register a production URL.
      </p>
      <div v-if="kind === 'trigger.githubIssues' && productionUrl">
        <p class="font-medium">
          Published trigger health
        </p>
        <p class="text-muted-foreground">
          {{ deliveryOutcome }}
        </p>
        <p
          v-if="deliveryHealth?.lastReceivedAt"
          class="text-muted-foreground"
        >
          Last verified delivery: {{ displayTime(deliveryHealth.lastReceivedAt) }}
        </p>
      </div>
      <div v-else-if="listener">
        <p class="font-medium">
          Listening for one request (up to 2 minutes)
        </p>
        <p class="break-all text-muted-foreground">
          {{ listener.url }}
        </p>
        <div class="mt-1 flex gap-2">
          <Button
            variant="outline"
            size="sm"
            @click="copy(listener.url)"
          >
            Copy test URL
          </Button>
          <Button
            variant="ghost"
            size="sm"
            @click="stopListening"
          >
            Stop listening
          </Button>
        </div>
      </div>
      <Button
        v-else-if="kind === 'trigger.webhook'"
        size="sm"
        :disabled="starting"
        @click="startListening"
      >
        Listen for test event
      </Button>
    </template>
    <template v-else-if="kind === 'callback'">
      <p class="text-muted-foreground">
        An administrator manages one callback per application. Notifications are unverified hints.
      </p>
      <div v-if="registration?.kind === 'callback'">
        <p class="font-medium">
          Published trigger health
        </p>
        <p class="text-muted-foreground">
          {{ deliveryOutcome }}
        </p>
        <p
          v-if="deliveryHealth?.lastReceivedAt"
          class="text-muted-foreground"
        >
          Last delivery: {{ displayTime(deliveryHealth.lastReceivedAt) }}
        </p>
      </div>
      <p
        v-else
        class="text-muted-foreground"
      >
        Publish and activate this trigger to receive notifications.
      </p>
    </template>
    <template v-else-if="kind === 'trigger.cron'">
      <p class="text-muted-foreground">
        {{ nextFire ? `Next saved run: ${nextFire}` : 'No upcoming run on the saved schedule.' }}
      </p>
    </template>
    <template v-else>
      <p class="font-medium">
        Published trigger health
      </p>
      <template v-if="saved && !infoError">
        <p
          v-if="!saved.active"
          class="text-muted-foreground"
        >
          {{ nodeType === 'trigger.sse' ? 'The connection is closed' : 'Polling is disabled' }} while the flow is inactive.
        </p>
        <template v-else-if="stream">
          <p
            v-if="streamProblem"
            :class="stream.status === EventStreamStatus.RECONNECTING ? 'text-muted-foreground' : 'text-destructive'"
          >
            {{ streamProblem }}
          </p>
          <dl class="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1">
            <dt>Status</dt>
            <dd>{{ streamStatus }}</dd>
            <dt>Connected since</dt>
            <dd>{{ stream.status === EventStreamStatus.CONNECTED ? displayTime(stream.connectedAt) : '—' }}</dd>
            <dt>Last event</dt>
            <dd>{{ displayTime(stream.lastEventAt) }}</dd>
            <dt>Reconnects</dt>
            <dd>{{ stream.reconnects }}</dd>
            <dt>After an interruption</dt>
            <dd>{{ stream.resumable ? 'Resumes after the last saved event if the server still has it' : 'Events sent in the meantime are lost' }}</dd>
          </dl>
          <p v-if="stream.possibleGaps">
            Events may be missing after {{ stream.possibleGaps }} {{ stream.possibleGaps === 1n ? 'reconnect' : 'reconnects' }}, because the last event had no ID.
          </p>
          <p
            v-if="stream.skippedEvents"
            class="text-destructive"
          >
            Skipped {{ stream.skippedEvents }} {{ stream.skippedEvents === 1n ? 'event' : 'events' }} above 256 KiB.
          </p>
        </template>
        <template v-else-if="health">
          <p
            v-if="health.overdue"
            class="text-destructive"
          >
            Poll overdue
          </p>
          <p v-else-if="health.inProgress">
            Poll in progress
          </p>
          <dl class="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1">
            <dt>Latest completed poll</dt>
            <dd>{{ pollOutcome }}</dd>
            <dt>Last attempt</dt>
            <dd>{{ displayTime(health.lastAttemptAt) }}</dd>
            <dt>Last success</dt>
            <dd>{{ displayTime(health.lastSuccessAt) }}</dd>
            <dt>Next poll</dt>
            <dd>{{ displayTime(health.nextPollAt) }}</dd>
          </dl>
        </template>
        <p
          v-else
          class="text-muted-foreground"
        >
          {{ nodeType === 'trigger.sse' ? 'This stream is not registered on the published flow.' : 'No matching poll is registered on the published flow.' }}
        </p>
      </template>
    </template>
  </section>
</template>
