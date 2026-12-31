<script setup lang="ts">
import { ref } from 'vue'
import { packageClient } from '@/api/client'
import PackageUpdateReview from '@/components/PackageUpdateReview.vue'
import { Button } from '@/components/ui/button'
import { useLibraryPage } from '@/composables/useLibraryPage'
import type { PackageReleaseKey } from '@/gen/wormation/v1/flow_package_pb'

const props = defineProps<{ release: PackageReleaseKey; editable: boolean }>()
const emit = defineEmits<{ restored: [] }>()
const restore = ref<number>()
const { items, pending, error, nextOffset, load } = useLibraryPage(async (offset, signal) => {
  const result = await packageClient.listPackageDeployments({ release: props.release, offset }, { signal })
  return { items: result.deployments, nextOffset: result.nextOffset }
})
void load()
</script>

<template>
  <div class="space-y-2 text-sm">
    <h4 class="font-semibold">
      Deployments
    </h4>
    <p
      v-if="error"
      role="alert"
      class="text-destructive"
    >
      {{ error }}
    </p>
    <div
      v-for="(item, index) in items"
      :key="item.number"
      class="flex min-h-8 flex-wrap items-center gap-x-4 gap-y-1"
    >
      <span :class="{ 'font-medium': index === 0 }">Deployment {{ item.number }}{{ index === 0 ? ' · Current' : '' }}</span>
      <span class="text-muted-foreground">{{ new Date(item.createdAt).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' }) }} · {{ item.author || 'System' }}</span>
      <code
        :title="item.digest"
        class="text-xs text-muted-foreground"
      >{{ item.digest.slice(0, 12) }}</code>
      <Button
        v-if="editable && index > 0"
        size="sm"
        variant="outline"
        @click="restore = restore === item.number ? undefined : item.number"
      >
        {{ restore === item.number ? 'Cancel' : 'Review restore' }}
      </Button>
    </div>
    <Button
      v-if="nextOffset !== undefined || error"
      size="sm"
      variant="outline"
      :disabled="pending"
      @click="load(nextOffset)"
    >
      Load deployments
    </Button>
    <PackageUpdateReview
      v-if="restore && editable"
      :key="restore"
      data-restore-review
      :release="release"
      :restore="restore"
      @applied="restore = undefined; load(); emit('restored')"
    />
  </div>
</template>
