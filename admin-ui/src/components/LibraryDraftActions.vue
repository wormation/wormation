<script setup lang="ts">
import { FilePenLine } from '@lucide/vue'
import { ref } from 'vue'
import { useRoute } from 'vue-router'

import { Button } from '@/components/ui/button'
import { editDeployedVersionLabel, usePackageDraftNavigation } from '@/composables/usePackageDraftNavigation'
import type { PackageReleaseKey } from '@/gen/wormation/v1/flow_package_pb'
import { notifyError } from '@/lib/errorNotifications'
import { formatPackageVersion } from '@/lib/packageVersion'

const props = defineProps<{ packageName: string; hasDraft: boolean; latest?: PackageReleaseKey }>()
const route = useRoute()
const openDraft = usePackageDraftNavigation()
const busy = ref(false)

async function editLatest(release: PackageReleaseKey) {
  if (busy.value) return
  busy.value = true
  try {
    await openDraft(release, props.hasDraft, 'edit')
  } catch (error) {
    notifyError('Could not open the deployed version', { error })
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <Button
    v-if="hasDraft"
    size="sm"
    variant="outline"
    as-child
  >
    <RouterLink :to="{ name: 'package-draft', params: { name: packageName }, query: { hideUnused: route.query.hideUnused } }">
      Open draft
    </RouterLink>
  </Button>
  <Button
    v-if="latest"
    size="sm"
    variant="outline"
    :title="`Edit ${packageName}@${formatPackageVersion(latest.version)}`"
    :disabled="busy"
    @click="editLatest(latest)"
  >
    <FilePenLine aria-hidden="true" /> {{ editDeployedVersionLabel }}
  </Button>
</template>
