<script setup lang="ts">
import { ArrowUp, ChevronLeft, ChevronRight, MessageSquare, Plus, Trash2 } from '@lucide/vue'
import { useIntervalFn } from '@vueuse/core'
import { computed, nextTick, onScopeDispose, ref, shallowRef, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { toast } from 'vue-sonner'

import { errorMessage, workflowChatClient } from '@/api/client'
import SimpleSelect from '@/components/SimpleSelect.vue'
import WorkflowChatReply from '@/components/WorkflowChatReply.vue'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { useConfirm } from '@/composables/useConfirm'
import { formatTime } from '@/flow/runview'
import {
  ChatTurnStatus, type GetConversationResponse, type ListChatWorkflowsResponse,
  type ListConversationsResponse, type SendChatMessageRequest,
} from '@/gen/wormation/v1/workflow_chat_pb'
import { notifyError } from '@/lib/errorNotifications'
import { useAuthStore } from '@/stores/auth'

const route = useRoute()
const router = useRouter()
const auth = useAuthStore()
const confirm = useConfirm()
const tenant = computed(() => auth.user?.tenantId)
const conversationId = computed(() => typeof route.params.id === 'string' ? route.params.id : '')
const newConversationRoute = { name: 'workflow-chat', params: { id: null } }
const history = shallowRef<ListConversationsResponse>()
const workflows = shallowRef<ListChatWorkflowsResponse>()
const thread = shallowRef<GetConversationResponse>()
const historyPage = ref(0)
const workflowPage = ref(0)
const historyRevision = ref(0)
const historyError = ref('')
const workflowError = ref('')
const threadError = ref('')
const sendError = ref('')
const workflowId = ref<string>()
const message = ref('')
const sending = ref(false)
const deleting = shallowRef<AbortController>()
const transcriptPane = ref<HTMLElement>()
const pending = computed(() => thread.value?.turns.at(-1)?.status === ChatTurnStatus.PENDING)
const full = computed(() => (thread.value?.turns.length ?? 0) >= 32)
const workflowOptions = computed(() => workflows.value?.workflows.map(({ id, name }) => ({ value: id, label: name })) ?? [])
const messageBytes = computed(() => new TextEncoder().encode(message.value).length)
const canSend = computed(() => !sending.value && !deleting.value && !pending.value && !full.value
  && (conversationId.value ? !!thread.value : !!workflowId.value)
  && !!message.value.trim() && messageBytes.value <= 8192)
const pageSize = 25

watch([tenant, historyPage, historyRevision], async ([expectedTenantId, page], _, onCleanup) => {
  const controller = new AbortController()
  onCleanup(() => controller.abort())
  historyError.value = ''
  if (!expectedTenantId) return
  try {
    const response = await workflowChatClient.listConversations({ expectedTenantId, offset: page * pageSize }, { signal: controller.signal })
    if (!controller.signal.aborted) history.value = response
  } catch (error) {
    if (!controller.signal.aborted) historyError.value = errorMessage(error)
  }
}, { immediate: true })

watch([tenant, workflowPage], async ([expectedTenantId, page], _, onCleanup) => {
  const controller = new AbortController()
  onCleanup(() => controller.abort())
  workflowError.value = ''
  workflows.value = undefined
  workflowId.value = undefined
  if (!expectedTenantId) return
  try {
    const response = await workflowChatClient.listChatWorkflows({ expectedTenantId, offset: page * pageSize }, { signal: controller.signal })
    if (!controller.signal.aborted) workflows.value = response
  } catch (error) {
    if (!controller.signal.aborted) workflowError.value = errorMessage(error)
  }
}, { immediate: true })

let threadRequest: AbortController | undefined
async function loadThread(expectedTenantId: string, id: string, afterTurn = 0) {
  threadRequest?.abort()
  const controller = new AbortController()
  threadRequest = controller
  try {
    const response = await workflowChatClient.getConversation(
      { expectedTenantId, conversationId: id, afterTurn }, { signal: controller.signal },
    )
    if (controller.signal.aborted) return
    threadError.value = ''
    const earlier = thread.value?.turns.filter((turn) => turn.number <= afterTurn) ?? []
    thread.value = { ...response, turns: [...earlier, ...response.turns] }
  } catch (error) {
    if (!controller.signal.aborted) {
      thread.value = undefined
      threadError.value = errorMessage(error)
    }
  } finally {
    if (threadRequest === controller) threadRequest = undefined
  }
}

watch(() => thread.value?.turns, async (turns) => {
  const pane = transcriptPane.value
  if (!turns?.length || !pane || pane.scrollHeight - pane.clientHeight - pane.scrollTop > 48) return
  await nextTick()
  pane.scrollTop = pane.scrollHeight
})

let sendRequest: AbortController | undefined
let attempt: Pick<SendChatMessageRequest, 'target' | 'messageId' | 'message'> | undefined

function resetConversation() {
  threadRequest?.abort()
  sendRequest?.abort()
  thread.value = undefined
  threadError.value = ''
  sendError.value = ''
  sending.value = false
  message.value = ''
  attempt = undefined
  workflowId.value = undefined
  workflowPage.value = 0
}

function newConversation() {
  if (conversationId.value) void router.push(newConversationRoute)
  else resetConversation()
}

watch([tenant, conversationId], ([expectedTenantId, id]) => {
  resetConversation()
  if (expectedTenantId && id) void loadThread(expectedTenantId, id)
}, { immediate: true })

useIntervalFn(() => {
  const last = thread.value?.turns.at(-1)
  if (!threadRequest && tenant.value && last?.status === ChatTurnStatus.PENDING) {
    void loadThread(tenant.value, conversationId.value, last.number - 1)
  }
}, 2000)

onScopeDispose(() => {
  sendRequest?.abort()
  threadRequest?.abort()
  deleting.value?.abort()
})

async function deleteConversation() {
  const expectedTenantId = tenant.value
  const id = conversationId.value
  if (!expectedTenantId || !id || sending.value || deleting.value) return

  const controller = new AbortController()
  deleting.value = controller
  try {
    const confirmed = await confirm({
      title: 'Delete this conversation?',
      message: 'This permanently deletes the chat transcript. Existing workflow runs and any AI Agent memory have separate retention.',
      confirmLabel: 'Delete conversation',
      destructive: true,
    })
    if (!confirmed || controller.signal.aborted || tenant.value !== expectedTenantId || conversationId.value !== id) return

    await workflowChatClient.deleteConversation(
      { expectedTenantId, conversationId: id }, { signal: controller.signal },
    )
    if (controller.signal.aborted || tenant.value !== expectedTenantId) return
    historyPage.value = 0
    historyRevision.value++
    if (conversationId.value === id) {
      await router.replace(newConversationRoute)
    }
    toast.success('Conversation deleted')
  } catch (error) {
    if (!controller.signal.aborted && tenant.value === expectedTenantId) {
      notifyError('Could not delete the conversation', { error })
    }
  } finally {
    deleting.value = undefined
  }
}

async function send() {
  const expectedTenantId = tenant.value
  if (!expectedTenantId || !canSend.value) return
  const id = conversationId.value
  const workflow = workflowId.value
  const target: SendChatMessageRequest['target'] = id
    ? { case: 'conversationId', value: id }
    : workflow ? { case: 'workflowId', value: workflow } : { case: undefined }
  if (!attempt || attempt.message !== message.value || attempt.target.case !== target.case || attempt.target.value !== target.value) {
    attempt = { messageId: crypto.randomUUID(), target, message: message.value }
  }
  const controller = new AbortController()
  sendRequest = controller
  sendError.value = ''
  sending.value = true
  try {
    const response = await workflowChatClient.sendChatMessage({ expectedTenantId, ...attempt }, { signal: controller.signal })
    if (controller.signal.aborted) return
    message.value = ''
    attempt = undefined
    historyPage.value = 0
    historyRevision.value++
    if (id) {
      await loadThread(expectedTenantId, id, thread.value?.turns.at(-1)?.number ?? 0)
    } else {
      await router.push({ name: 'workflow-chat', params: { id: response.conversationId } })
    }
  } catch (error) {
    if (!controller.signal.aborted) sendError.value = errorMessage(error)
  } finally {
    if (sendRequest === controller) {
      sendRequest = undefined
      sending.value = false
    }
  }
}

function sendFromShortcut(event: KeyboardEvent) {
  if (event.isComposing || event.defaultPrevented) return
  event.preventDefault()
  if (!event.repeat) void send()
}
</script>

<template>
  <main class="p-5">
    <header class="mb-6">
      <h1 class="text-2xl font-semibold">
        Workflow Chat
      </h1>
      <p class="mt-1 text-sm text-muted-foreground">
        Send a message to a published workflow and read its reply.
      </p>
    </header>

    <div class="grid min-w-0 gap-6 md:grid-cols-[15rem_minmax(0,1fr)]">
      <aside class="min-w-0 space-y-3">
        <Button
          variant="outline"
          class="w-full justify-start"
          :disabled="sending || !!deleting"
          @click="newConversation"
        >
          <Plus class="size-4" />
          New conversation
        </Button>
        <h2 class="pt-2 text-sm font-medium">
          Your conversations
        </h2>
        <p
          v-if="historyError"
          role="alert"
          class="text-sm text-destructive"
        >
          {{ historyError }}
        </p>
        <p
          v-else-if="!history"
          role="status"
          class="text-sm text-muted-foreground"
        >
          Loading conversations…
        </p>
        <p
          v-else-if="!history.conversations.length"
          class="text-sm text-muted-foreground"
        >
          No conversations on this page.
        </p>
        <ul
          v-else
          class="max-h-48 space-y-1 overflow-y-auto md:max-h-[65vh]"
        >
          <li
            v-for="item in history.conversations"
            :key="item.id"
          >
            <RouterLink
              :to="{ name: 'workflow-chat', params: { id: item.id } }"
              class="block rounded-md border-l-2 border-transparent px-3 py-2 text-sm hover:bg-muted focus-visible:outline-ring"
              active-class="border-l-primary bg-muted"
            >
              <span class="block truncate">{{ item.flowName }}</span>
              <span class="block text-xs text-muted-foreground">{{ formatTime(item.updatedAt) }}</span>
            </RouterLink>
          </li>
        </ul>
        <div
          v-if="historyPage || history?.hasMore"
          class="flex gap-2"
        >
          <Button
            size="icon-sm"
            variant="outline"
            aria-label="Newer conversations"
            :disabled="!historyPage"
            @click="historyPage--"
          >
            <ChevronLeft class="size-4" />
          </Button>
          <Button
            size="icon-sm"
            variant="outline"
            aria-label="Older conversations"
            :disabled="!history?.hasMore"
            @click="historyPage++"
          >
            <ChevronRight class="size-4" />
          </Button>
        </div>
      </aside>

      <section
        class="min-w-0 rounded-lg border"
        aria-label="Conversation"
      >
        <div
          v-if="conversationId"
          class="flex items-center justify-between gap-3 border-b px-4 py-4 sm:px-6"
        >
          <h2 class="wrap-anywhere text-base font-semibold">
            {{ thread?.conversation?.flowName ?? 'Conversation' }}
          </h2>
          <Button
            v-if="thread?.conversation"
            size="sm"
            variant="outline"
            class="shrink-0 text-destructive"
            :disabled="sending || !!deleting"
            @click="deleteConversation"
          >
            <Trash2 class="size-4" />
            Delete conversation
          </Button>
        </div>
        <div
          v-else
          class="border-b px-4 py-4 sm:px-6"
        >
          <label
            for="chat-workflow"
            class="mb-2 block text-sm font-medium"
          >Workflow</label>
          <div class="flex items-center gap-2">
            <SimpleSelect
              id="chat-workflow"
              v-model="workflowId"
              placeholder="Choose a workflow"
              :options="workflowOptions"
              :disabled="!workflowOptions.length || sending"
            />
            <Button
              v-if="workflowPage"
              size="icon-sm"
              variant="outline"
              aria-label="Previous workflows"
              :disabled="sending"
              @click="workflowPage--"
            >
              <ChevronLeft class="size-4" />
            </Button>
            <Button
              v-if="workflows?.hasMore"
              size="icon-sm"
              variant="outline"
              aria-label="More workflows"
              :disabled="sending"
              @click="workflowPage++"
            >
              <ChevronRight class="size-4" />
            </Button>
          </div>
          <p
            v-if="workflowError"
            role="alert"
            class="mt-2 text-sm text-destructive"
          >
            {{ workflowError }}
          </p>
          <p
            v-else-if="workflows && !workflowOptions.length"
            class="mt-2 text-sm text-muted-foreground"
          >
            No chat workflows on this page. Activate a published flow with a Conversation Trigger to use it here.
          </p>
        </div>

        <div
          ref="transcriptPane"
          class="min-h-44 max-h-[60vh] overflow-y-auto p-4 sm:px-6"
        >
          <p
            v-if="threadError"
            role="alert"
            class="text-sm text-destructive"
          >
            {{ threadError }}
          </p>
          <Button
            v-if="threadError && tenant"
            size="sm"
            variant="outline"
            class="mt-3"
            @click="loadThread(tenant, conversationId)"
          >
            Reload conversation
          </Button>
          <p
            v-else-if="conversationId && !thread"
            role="status"
            class="text-sm text-muted-foreground"
          >
            Loading conversation…
          </p>
          <div
            v-else-if="!conversationId"
            class="flex items-start gap-3 py-6 text-sm text-muted-foreground"
          >
            <MessageSquare class="size-5 shrink-0 text-primary" />
            <p>Choose a workflow and send the first message. Its reply will appear here.</p>
          </div>
          <ol
            v-else
            class="space-y-5"
            role="log"
            aria-label="Chat transcript"
          >
            <li
              v-for="turn in thread?.turns"
              :key="turn.id"
              class="space-y-3 border-b pb-5 last:border-0 last:pb-0"
            >
              <div class="max-w-prose">
                <p class="mb-1 text-xs font-medium text-muted-foreground">
                  You
                </p>
                <p class="wrap-anywhere whitespace-pre-wrap rounded-md bg-muted px-3 py-2 text-sm">
                  {{ turn.message }}
                </p>
              </div>
              <div class="max-w-prose border-l-2 border-primary/40 pl-3">
                <p class="mb-1 text-xs font-medium text-muted-foreground">
                  Workflow
                </p>
                <WorkflowChatReply
                  v-if="turn.status === ChatTurnStatus.REPLIED"
                  :text="turn.reply"
                />
                <p
                  v-else-if="turn.status === ChatTurnStatus.PENDING"
                  class="text-sm text-muted-foreground"
                >
                  Waiting for the workflow to reply…
                </p>
                <p
                  v-else-if="turn.status === ChatTurnStatus.CANCELLED"
                  class="text-sm text-destructive"
                >
                  The workflow run was cancelled.
                </p>
                <p
                  v-else
                  class="text-sm text-destructive"
                >
                  The workflow could not reply.
                </p>
              </div>
            </li>
          </ol>
        </div>

        <form
          class="space-y-2 border-t p-4 sm:px-6"
          @submit.prevent="send"
        >
          <label
            for="chat-message"
            class="block text-sm font-medium"
          >Message</label>
          <Textarea
            id="chat-message"
            v-model="message"
            rows="2"
            maxlength="8192"
            :disabled="sending || !!deleting || full || !!threadError"
            @keydown.meta.enter.exact="sendFromShortcut"
            @keydown.ctrl.enter.exact="sendFromShortcut"
          />
          <p
            v-if="messageBytes > 8192"
            role="alert"
            class="text-sm text-destructive"
          >
            Messages can use up to 8 KiB.
          </p>
          <p
            v-if="sendError"
            role="alert"
            class="text-sm text-destructive"
          >
            {{ sendError }}
          </p>
          <p
            v-if="full"
            class="text-sm text-muted-foreground"
          >
            This conversation is full. Start a new conversation to keep chatting.
          </p>
          <div class="flex justify-end">
            <Button
              type="submit"
              :disabled="!canSend"
              title="Send message (Ctrl/⌘+Enter)"
              aria-keyshortcuts="Control+Enter Meta+Enter"
            >
              <ArrowUp class="size-4" />
              {{ sending ? 'Sending…' : 'Send' }}
            </Button>
          </div>
        </form>
      </section>
    </div>
  </main>
</template>
