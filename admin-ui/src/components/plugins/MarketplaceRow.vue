<script setup lang="ts">
import { ChevronRight, Download } from '@lucide/vue'
import MarketplaceRepository from '@/components/MarketplaceRepository.vue'
import PluginStatus from '@/components/PluginStatus.vue'
import { Button } from '@/components/ui/button'
import type { CuratedPlugin, MarketplaceInstance, PluginRepository } from '@/gen/wormation/v1/plugin_pb'
import PluginQualityBadge from './PluginQualityBadge.vue'

defineProps<{ repo: PluginRepository; instance?: MarketplaceInstance; curated?: CuratedPlugin }>()
const emit = defineEmits<{ install: []; versions: [] }>()
</script>

<template>
  <div class="flex flex-wrap items-center justify-between gap-3 rounded-xl border bg-card p-4 text-card-foreground shadow-xs transition-colors hover:border-primary/40">
    <div class="min-w-0 flex-1 basis-64 space-y-1">
      <MarketplaceRepository
        :name="repo.name"
        :instance="instance"
        link
      >
        <template v-if="curated">
          <span class="rounded-md bg-primary/10 px-2 py-0.5 text-xs font-medium text-primary-text">Curated</span>
          <PluginQualityBadge :level="curated.quality" />
        </template>
        <PluginStatus :state="repo.installed ? 'Installed' : 'Not installed'" />
      </MarketplaceRepository>
      <p class="max-w-prose text-muted-foreground [overflow-wrap:anywhere]">
        {{ repo.description }}
      </p>
    </div>
    <div class="flex gap-2">
      <Button
        variant="outline"
        @click="emit('versions')"
      >
        Versions <ChevronRight />
      </Button>
      <Button
        v-if="!repo.installed"
        :aria-label="`Install ${repo.name}`"
        @click="emit('install')"
      >
        <Download /> Install
      </Button>
    </div>
  </div>
</template>
