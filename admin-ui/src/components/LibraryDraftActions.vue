<script setup lang="ts">
import { FilePenLine } from '@lucide/vue'
import { ref } from 'vue'
import { useRoute } from 'vue-router'

import { Button } from '@/components/ui/button'
import { usePackageDraftNavigation } from '@/composables/usePackageDraftNavigation'
import type { PackageReleaseKey } from '@/gen/wormation/v1/flow_package_pb'
import { notifyError } from '@/lib/errorNotifications'
import { formatPackageVersion } from '@/lib/packageVersion'

const props = defineProps<{ packageName: string; hasDraft: boolean; latest?: PackageReleaseKey; draftsView?: boolean }>()
const emit = defineEmits<{ changed: [packageName: string] }>()
const route = useRoute()
const openDraft = usePackageDraftNavigation(name => emit('changed', name))
const busy = ref(false)

async function open(edit: boolean) {
  if (busy.value) return
  busy.value = true
  try {
    const { latest: release, packageName, hasDraft } = props
    if (edit && release) await openDraft({ mode: 'edit', release, hasDraft })
    else if (hasDraft) await openDraft({ mode: 'prepare', release, packageName })
    else if (release) await openDraft({ mode: 'create', release })
  } catch (error) {
    notifyError('Could not open the package draft', { error })
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <Button
    v-if="draftsView"
    size="sm"
    as-child
  >
    <RouterLink :to="{ name: 'package-draft', params: { name: packageName }, query: { hideUnused: route.query.hideUnused } }">
      Open draft
    </RouterLink>
  </Button>
  <Button
    v-if="latest"
    size="sm"
    :variant="draftsView ? 'outline' : 'default'"
    :title="`Edit ${packageName}@${formatPackageVersion(latest.version)}`"
    :disabled="busy"
    @click="open(true)"
  >
    <FilePenLine aria-hidden="true" /> Edit {{ formatPackageVersion(latest.version) }}
  </Button>
  <Button
    v-if="!draftsView && (latest || hasDraft)"
    size="sm"
    variant="outline"
    :disabled="busy"
    @click="open(false)"
  >
    {{ hasDraft ? 'Prepare new release' : 'Create new draft' }}
  </Button>
</template>
