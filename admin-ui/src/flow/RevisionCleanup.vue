<script setup lang="ts">
import { equals } from '@bufbuild/protobuf'
import { Code, ConnectError } from '@connectrpc/connect'
import { onMounted, onUnmounted, shallowRef } from 'vue'
import { toast } from 'vue-sonner'

import { errorMessage, versionClient } from '@/api/client'
import { Button } from '@/components/ui/button'
import { DialogFooter } from '@/components/ui/dialog'
import { useConfirm } from '@/composables/useConfirm'
import { RevisionCleanupReviewSchema, type PreviewRevisionCleanupResponse } from '@/gen/wormation/v1/version_pb'

const props = defineProps<{ flowId: string }>()
const emit = defineEmits<{ back: [] }>()
const preview = shallowRef<PreviewRevisionCleanupResponse>()
const busy = shallowRef<'loading' | 'confirming' | 'deleting'>()
const error = shallowRef('')
const unsupported = shallowRef(false)
const onLaterPage = shallowRef(false)
const request = new AbortController()
const confirm = useConfirm()

function ranges(versions: bigint[]) {
  const labels: string[] = []
  for (let i = 0; i < versions.length; i++) {
    const first = versions[i]
    while (versions[i + 1] === versions[i] + 1n) i++
    labels.push(first === versions[i] ? `v${first}` : `v${first}–v${versions[i]}`)
  }
  return labels.join(', ')
}

async function load(pinsAfter = 0n) {
  if (busy.value) return
  busy.value = 'loading'
  error.value = ''
  try {
    const result = await versionClient.previewRevisionCleanup({ flowId: props.flowId, pinsAfter }, { signal: request.signal })
    if (!result.review || result.review.flowId !== props.flowId) throw new Error('Review unavailable.')
    const previous = preview.value?.review
    if (previous && !equals(RevisionCleanupReviewSchema, previous, result.review)) {
      throw new Error('Version history changed. Preview cleanup again.')
    }
    preview.value = result
    onLaterPage.value = pinsAfter > 0n
  } catch (cause) {
    preview.value = undefined
    unsupported.value = cause instanceof ConnectError && cause.code === Code.Unimplemented
    error.value = unsupported.value ? 'This server does not support revision cleanup.' : errorMessage(cause)
  } finally {
    busy.value = undefined
  }
}

async function remove() {
  const result = preview.value
  const review = result?.review
  if (busy.value || !result || !review?.versions.length) return
  const count = review.versions.length
  busy.value = 'confirming'
  try {
    const accepted = await confirm({
      title: `Permanently delete ${count} ${count === 1 ? 'revision' : 'revisions'}?`,
      message: `This overrides retention settings for “${result.name}”. You won’t be able to compare or restore the listed revisions. This cannot be undone.`,
      confirmLabel: 'Delete permanently',
      destructive: true,
    })
    if (!accepted || request.signal.aborted || review.flowId !== props.flowId) return
    busy.value = 'deleting'
    const { deleted } = await versionClient.cleanUpRevisions({ review, confirm: true, ignoreRetention: true })
    toast.success(`Deleted ${deleted} ${deleted === 1 ? 'revision' : 'revisions'}.`)
    emit('back')
  } catch (cause) {
    preview.value = undefined
    error.value = `${errorMessage(cause)} Refresh history to check which revisions remain.`
  } finally {
    busy.value = undefined
  }
}

onMounted(() => load())
onUnmounted(() => request.abort())
</script>

<template>
  <section class="space-y-3 text-sm">
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
    </p>
    <p
      v-if="busy && busy !== 'confirming'"
      role="status"
    >
      {{ busy === 'loading' ? 'Checking saved revisions…' : 'Deleting reviewed revisions…' }}
    </p>
    <template v-if="preview?.review">
      <p class="break-words font-medium">
        {{ preview.name }}
      </p>
      <dl class="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 tabular-nums">
        <dt class="text-muted-foreground">
          Draft
        </dt>
        <dd>v{{ preview.review.draftVersion }}</dd>
        <template v-if="preview.review.publishedVersion">
          <dt class="text-muted-foreground">
            Published
          </dt>
          <dd>v{{ preview.review.publishedVersion }}</dd>
        </template>
        <template v-if="preview.pinnedVersions.length || onLaterPage">
          <dt class="text-muted-foreground">
            Protected by calls
          </dt>
          <dd class="break-words">
            {{ ranges(preview.pinnedVersions) || 'No more protected versions.' }}
            <Button
              v-if="preview.nextPinsAfter"
              size="sm"
              variant="link"
              :disabled="!!busy"
              @click="load(preview.nextPinsAfter)"
            >
              Next protected versions
            </Button>
            <Button
              v-if="onLaterPage"
              size="sm"
              variant="link"
              :disabled="!!busy"
              @click="load()"
            >
              First protected versions
            </Button>
          </dd>
        </template>
      </dl>
      <div
        v-if="preview.review.versions.length"
        class="space-y-2 border-t pt-3"
      >
        <p class="font-medium">
          Delete permanently
        </p>
        <p class="max-h-32 overflow-auto break-words tabular-nums">
          {{ ranges(preview.review.versions) }}
        </p>
        <p>These revisions can no longer be compared or restored. Executions and retention settings stay unchanged.</p>
        <p v-if="preview.more">
          More revisions qualify. Review the next batch separately.
        </p>
      </div>
      <p v-else>
        All remaining revisions are protected.
      </p>
    </template>
  </section>
  <DialogFooter>
    <Button
      variant="ghost"
      :disabled="busy === 'deleting'"
      @click="emit('back')"
    >
      {{ error ? 'Refresh history' : preview?.review?.versions.length ? 'Cancel' : 'Back to history' }}
    </Button>
    <Button
      v-if="error && !unsupported"
      variant="outline"
      @click="load()"
    >
      Preview again
    </Button>
    <Button
      v-if="preview?.review?.versions.length"
      variant="destructive"
      :disabled="!!busy"
      @click="remove"
    >
      Delete {{ preview.review.versions.length }} {{ preview.review.versions.length === 1 ? 'revision' : 'revisions' }}
    </Button>
  </DialogFooter>
</template>
