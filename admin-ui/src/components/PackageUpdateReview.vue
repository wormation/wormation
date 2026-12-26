<script setup lang="ts">
import { create, equals } from '@bufbuild/protobuf'
import { computed, ref, watch } from 'vue'
import { toast } from 'vue-sonner'

import { errorMessage, packageClient } from '@/api/client'
import PackageBindingsForm from '@/components/PackageBindingsForm.vue'
import { Button } from '@/components/ui/button'
import { useConfirm } from '@/composables/useConfirm'
import { PackageBindingsSchema, type PackageReleaseKey, type ReviewPackageResponse, type ReviewPackageUpdateResponse } from '@/gen/wormation/v1/flow_package_pb'
import { formatPackageVersion } from '@/lib/packageVersion'

const props = defineProps<{ release: PackageReleaseKey; restore?: number; draft?: ReviewPackageResponse }>()
const emit = defineEmits<{ applied: [] }>()
const confirm = useConfirm()
const label = computed(() => formatPackageVersion(props.release.version))
const action = computed(() => props.restore ? `Restore deployment ${props.restore}` : `Update ${label.value}`)
const busy = ref(false)
const error = ref('')
const review = ref<ReviewPackageUpdateResponse>()
const bindings = ref(create(PackageBindingsSchema))
const modified = computed(() => !review.value?.suggested || !equals(PackageBindingsSchema, bindings.value, review.value.suggested))
const acceptedBase = ref(false)
const mismatch = computed(() => !props.restore && review.value && !review.value.baseMatches && !acceptedBase.value)
const baseLabel = computed(() => props.draft?.baseVersion
  ? `${formatPackageVersion(props.draft.baseVersion)} · Deployment ${props.draft.baseDeployment}`
  : 'an unknown version')

async function compare(custom = false, signal?: AbortSignal) {
  busy.value = true
  error.value = ''
  if (!custom) acceptedBase.value = false
  try {
    let result = await packageClient.reviewPackageUpdate({
      release: props.release, restore: props.restore, bindings: custom ? bindings.value : undefined,
    }, { signal })
    if (signal?.aborted) return
    if (custom && result.current !== review.value?.current) {
      result = await packageClient.reviewPackageUpdate({ release: props.release, restore: props.restore }, { signal })
      if (signal?.aborted) return
      acceptedBase.value = false
    }
    review.value = result
    bindings.value = result.suggested ?? create(PackageBindingsSchema)
  } catch (failure) {
    if (!signal?.aborted) error.value = errorMessage(failure)
  } finally {
    if (!signal?.aborted) busy.value = false
  }
}

watch(() => props.draft, (draft, previous, invalidate) => {
  const controller = new AbortController()
  invalidate(() => controller.abort())
  const keep = !!review.value && !!previous && previous.revision === draft?.revision
    && previous.baseDeployment === draft.baseDeployment && previous.baseDigest === draft.baseDigest
  if (!keep) {
    review.value = undefined
    acceptedBase.value = false
  }
  void compare(keep, controller.signal)
}, { immediate: true })

async function apply() {
  const checked = review.value
  if (!checked || busy.value || modified.value) return
  const target = { release: props.release, restore: props.restore, bindings: bindings.value }
  if (!await confirm({
    title: `${action.value}?`,
    message: `Future calls to ${props.release.packageName}@${label.value} in this tenant will use this deployment. Calls already dispatched will finish on their original deployment.`,
    confirmLabel: action.value,
  })) return
  busy.value = true
  try {
    const { deployment } = await packageClient.updatePackage({ target, revision: checked.revision })
    toast.success(`Updated ${label.value} · Deployment ${deployment?.number}`)
    emit('applied')
  } catch (failure) {
    error.value = errorMessage(failure)
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <section class="space-y-3 border-l-2 border-primary pl-4 text-sm">
    <h3 class="font-semibold">
      {{ action }} <span
        v-if="review"
        class="font-normal text-muted-foreground"
      >· Current deployment {{ review.current }}</span>
    </h3>
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
    </p>
    <Button
      v-if="error"
      variant="outline"
      :disabled="busy"
      @click="compare()"
    >
      Review update again
    </Button>
    <p
      v-else-if="busy"
      role="status"
    >
      Checking deployment…
    </p>
    <template v-else-if="mismatch">
      <p>
        This shared draft started from {{ baseLabel }}. It may contain changes intended for a different deployment.
      </p>
      <Button
        variant="outline"
        @click="acceptedBase = true"
      >
        Compare this draft with {{ label }}
      </Button>
    </template>
    <template v-else-if="review?.preview">
      <template v-if="review.entryChanges.length">
        <p>Entry points changed. Publish a new release to use these changes.</p>
        <ul class="list-disc pl-5">
          <li
            v-for="change in review.entryChanges"
            :key="change"
          >
            {{ change }}
          </li>
        </ul>
      </template>
      <template v-else>
        <p v-if="review.unchanged">
          Already up to date.
        </p>
        <p v-else>
          Entry points are unchanged. Existing callers will use this update.
        </p>
        <ul
          v-if="review.changes.length"
          class="list-disc pl-5"
        >
          <li
            v-for="(change, index) in review.changes"
            :key="index"
          >
            {{ change }}
          </li>
        </ul>
        <p
          v-for="dependency in review.preview.summary?.dependencies"
          :key="dependency.digest"
        >
          Requires {{ dependency.packageName }}@{{ formatPackageVersion(dependency.version) }}
        </p>
        <PackageBindingsForm
          v-model="bindings"
          :preview="review.preview"
          :sources="draft?.testBindings"
          bindings-only
        />
        <Button
          v-if="modified"
          variant="outline"
          @click="compare(true)"
        >
          Review binding changes
        </Button>
        <Button
          v-else-if="!review.unchanged"
          :disabled="!!review.preview.problems.length || bindings.credentials.length !== review.preview.credentials.length"
          @click="apply"
        >
          {{ action }}
        </Button>
      </template>
    </template>
  </section>
</template>
