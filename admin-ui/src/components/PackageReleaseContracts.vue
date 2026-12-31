<script setup lang="ts">
import PackageEntryDiagram from '@/components/PackageEntryDiagram.vue'
import type { PackageReleaseSummary } from '@/gen/wormation/v1/flow_package_pb'
import { packageColor } from '@/lib/packageIdentity'
import { formatPackageVersion } from '@/lib/packageVersion'

defineProps<{ release: PackageReleaseSummary }>()
</script>

<template>
  <div
    class="min-w-0 space-y-5"
    :style="{ '--package-color': packageColor(release.release?.packageName ?? '') }"
  >
    <section
      v-if="release.entries.length"
      aria-label="Entry points"
    >
      <h4 class="text-sm font-semibold">
        {{ release.entries.length === 1 ? 'Entry point' : 'Entry points' }}
      </h4>
      <ul class="mt-2 space-y-4">
        <li
          v-for="entry in release.entries"
          :key="entry.key"
        >
          <PackageEntryDiagram :entry="entry" />
        </li>
      </ul>
    </section>
    <section
      v-if="release.dependencies.length"
      aria-label="Required packages"
    >
      <h4 class="text-sm font-semibold">
        Required packages
      </h4>
      <ul class="mt-2 flex flex-wrap gap-2 text-sm wrap-anywhere">
        <li
          v-for="dependency in release.dependencies"
          :key="dependency.digest"
        >
          <RouterLink
            :to="{ name: 'library', query: { search: dependency.packageName } }"
            class="flex items-center gap-2 rounded-md border bg-card px-3 py-1.5 hover:bg-accent"
          >
            <span
              aria-hidden="true"
              class="size-2.5 shrink-0 rounded-sm"
              :style="{ backgroundColor: packageColor(dependency.packageName) }"
            />
            {{ dependency.packageName }}@{{ formatPackageVersion(dependency.version) }}
          </RouterLink>
        </li>
      </ul>
    </section>
  </div>
</template>
