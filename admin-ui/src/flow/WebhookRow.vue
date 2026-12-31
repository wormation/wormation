<script setup lang="ts">
import { ChevronDown, Copy, History, TriangleAlert } from '@lucide/vue'
import { computed, ref, useId } from 'vue'
import { toast } from 'vue-sonner'

import CodeSnippet from '@/components/CodeSnippet.vue'
import { Button } from '@/components/ui/button'
import { webhookAccess, webhookCurl, webhookPath, webhookProblem, webhookUrl } from '@/flow/webhooks'
import { WebhookAuthentication, WebhookProtection, WebhookSource, type WebhookEndpoint } from '@/gen/wormation/v1/flow_pb'
import { notifyError } from '@/lib/errorNotifications'
import { useAuthStore } from '@/stores/auth'

const INLINE_IPS = 3

const props = defineProps<{ endpoint: WebhookEndpoint }>()
const auth = useAuthStore()
const id = useId()
const expanded = ref(false)
const url = computed(() => webhookUrl(props.endpoint))
const location = computed(() => webhookPath(props.endpoint))
const problem = computed(() => webhookProblem(props.endpoint))
const curl = computed(() => webhookCurl(props.endpoint))
const name = computed(() => props.endpoint.nodeName || props.endpoint.flowName)
const hiddenIps = computed(() => props.endpoint.allowedIps.length - INLINE_IPS)
const flowLink = computed(() => ({
  name: 'flow', params: { id: props.endpoint.flowId }, query: props.endpoint.nodeId ? { focusNode: props.endpoint.nodeId } : {},
}))
const noCurl = computed(() => props.endpoint.authentication === WebhookAuthentication.GITHUB_SIGNATURE
  ? 'GitHub signs each request, so there is no command to call this webhook by hand. Redeliver an event from the webhook settings in GitHub to test it.'
  : 'Fix the problem above to get a command that calls this webhook.')

async function copy() {
  try {
    await navigator.clipboard.writeText(url.value)
    toast.success('URL copied')
  } catch {
    notifyError('Could not copy the URL', { message: 'Check whether this browser allows clipboard access.' })
  }
}
</script>

<template>
  <li class="py-4 text-sm">
    <div class="grid grid-cols-[minmax(0,1fr)_auto] gap-x-6 gap-y-3 lg:grid-cols-[minmax(0,3fr)_minmax(0,2fr)_auto]">
      <div class="grid min-w-0 content-start gap-x-4 gap-y-1 sm:grid-cols-[6rem_minmax(0,1fr)]">
        <span class="text-xs leading-6 font-semibold text-muted-foreground">{{ endpoint.methods.join(', ') || 'No method' }}</span>
        <code
          class="min-w-0 text-[0.9375rem] leading-6 break-all"
          :title="url"
        ><span class="text-muted-foreground">{{ location.prefix }}</span><span class="font-semibold">{{ location.path }}</span></code>
        <p class="text-muted-foreground sm:col-start-2">
          Starts
          <RouterLink
            :to="flowLink"
            class="font-medium break-words text-primary-text hover:underline"
          >
            {{ endpoint.flowName }}
          </RouterLink>
          <template v-if="endpoint.source === WebhookSource.LEGACY">
            through its legacy URL
          </template>
        </p>
      </div>

      <div class="col-span-2 row-start-2 min-w-0 space-y-1 sm:ps-28 lg:col-span-1 lg:row-start-auto lg:ps-0">
        <p class="leading-6">
          {{ webhookAccess(endpoint) || 'Rejects every request' }}
          <RouterLink
            v-if="endpoint.credentialId"
            :to="{ name: 'credentials', query: { credential: endpoint.credentialId } }"
            class="block break-words text-primary-text hover:underline"
          >
            {{ endpoint.credentialName }}
          </RouterLink>
        </p>
        <p
          v-if="endpoint.allowedIps.length"
          class="flex flex-wrap gap-x-2 gap-y-1 text-muted-foreground"
        >
          <span>From</span>
          <code
            v-for="ip in endpoint.allowedIps.slice(0, INLINE_IPS)"
            :key="ip"
            class="text-xs leading-5 break-all text-foreground"
          >{{ ip }}</code>
          <span v-if="hiddenIps > 0">and {{ hiddenIps }} more</span>
        </p>
        <p
          v-else-if="endpoint.protection !== WebhookProtection.UNAVAILABLE"
          class="text-muted-foreground"
        >
          From any IP address
        </p>
        <p
          v-if="endpoint.requestsPerMinute"
          class="text-muted-foreground"
        >
          Up to {{ endpoint.requestsPerMinute }} requests per minute
        </p>
      </div>

      <div class="col-start-2 row-start-1 flex items-start gap-1 lg:col-start-3">
        <Button
          size="icon-sm"
          variant="ghost"
          :aria-label="`Copy URL for ${name}`"
          title="Copy URL"
          @click="copy"
        >
          <Copy />
        </Button>
        <Button
          size="icon-sm"
          variant="ghost"
          :aria-label="`Details of ${name}`"
          title="Details"
          :aria-expanded="expanded"
          :aria-controls="id"
          @click="expanded = !expanded"
        >
          <ChevronDown
            class="motion-safe:transition-transform"
            :class="{ 'rotate-180': expanded }"
          />
        </Button>
      </div>
    </div>

    <div
      v-if="problem"
      class="mt-3 flex items-start gap-2 rounded-md bg-muted/50 px-3 py-2 sm:ms-28"
    >
      <TriangleAlert
        class="mt-0.5 size-4 shrink-0"
        :class="endpoint.protection === WebhookProtection.UNAVAILABLE ? 'text-destructive' : 'text-warning'"
        aria-hidden="true"
      />
      <p class="min-w-0">
        <span class="font-medium">{{ problem.title }}.</span>
        {{ problem.fix }}
      </p>
    </div>

    <div
      v-show="expanded"
      :id="id"
    >
      <div
        v-if="expanded"
        class="mt-4 grid gap-x-6 gap-y-4 sm:ps-28 lg:grid-cols-[minmax(0,1fr)_20rem]"
      >
        <div class="min-w-0 space-y-2">
          <template v-if="curl">
            <CodeSnippet
              :code="curl"
              language="shell"
              file="Call this webhook"
            />
            <p class="text-muted-foreground">
              This starts the published flow.
              <template v-if="curl.includes('$WEBHOOK')">
                Set the variables to the values from the credential first.
              </template>
              <template v-if="endpoint.allowedIps.length">
                Run it from an allowed IP address.
              </template>
            </p>
          </template>
          <p
            v-else
            class="text-muted-foreground"
          >
            {{ noCurl }}
          </p>
        </div>
        <div class="min-w-0 space-y-3">
          <div>
            <p class="font-medium">
              Full URL
            </p>
            <code class="text-xs break-all">{{ url }}</code>
          </div>
          <div v-if="hiddenIps > 0">
            <p class="font-medium">
              Allowed IP addresses
            </p>
            <ul class="max-h-48 overflow-y-auto">
              <li
                v-for="ip in endpoint.allowedIps"
                :key="ip"
              >
                <code class="text-xs break-all">{{ ip }}</code>
              </li>
            </ul>
          </div>
          <Button
            v-if="auth.operator"
            size="sm"
            variant="outline"
            as-child
          >
            <RouterLink :to="{ name: 'executions', query: { flow: endpoint.flowId } }">
              <History /> Show executions
            </RouterLink>
          </Button>
        </div>
      </div>
    </div>
  </li>
</template>
