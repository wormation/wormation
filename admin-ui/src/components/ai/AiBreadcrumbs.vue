<script setup lang="ts">
import { ChevronRight, Ellipsis } from '@lucide/vue'
import { useMediaQuery } from '@vueuse/core'
import { DropdownMenuContent, DropdownMenuItem, DropdownMenuPortal, DropdownMenuRoot, DropdownMenuTrigger } from 'reka-ui'
import { computed } from 'vue'
import type { RouteLocationRaw } from 'vue-router'
import { Button } from '@/components/ui/button'

type Crumb = { id: string; name: string; to: RouteLocationRaw }
const props = withDefaults(defineProps<{
  list: string
  to: RouteLocationRaw
  current: string
  replace?: boolean
  folders?: Crumb[]
}>(), { folders: () => [] })
const wide = useMediaQuery('(min-width: 48rem)')
const hidden = computed(() => props.folders.length > (wide.value ? 3 : 1) ? props.folders.slice(0, -1) : [])
const visible = computed(() => props.folders.slice(hidden.value.length))
</script>

<template>
  <nav
    :aria-label="`${list} breadcrumbs`"
    class="min-w-0 border-b px-3 py-1 md:px-5"
  >
    <ol class="flex min-h-7 min-w-0 items-center gap-1 text-sm text-muted-foreground">
      <li class="shrink-0">
        <RouterLink
          :to="to"
          :replace="replace"
          aria-current-value="false"
          class="rounded-sm px-1 hover:text-foreground hover:underline focus-visible:outline-2 focus-visible:outline-ring"
        >{{ list }}</RouterLink>
      </li>
      <li
        v-if="hidden.length"
        class="flex shrink-0 items-center gap-1"
      >
        <ChevronRight
          aria-hidden="true"
          class="size-3.5"
        />
        <DropdownMenuRoot :modal="false">
          <DropdownMenuTrigger as-child>
            <Button
              type="button"
              size="icon-xs"
              variant="ghost"
              aria-label="Show parent folders"
            >
              <Ellipsis />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuPortal>
            <DropdownMenuContent
              align="start"
              :side-offset="4"
              :collision-padding="8"
              class="z-50 max-h-(--reka-dropdown-menu-content-available-height) min-w-40 max-w-72 overflow-y-auto rounded-md border bg-popover p-1 text-sm text-popover-foreground shadow-md"
            >
              <DropdownMenuItem
                v-for="folder in hidden"
                :key="folder.id"
                as-child
              >
                <RouterLink
                  :to="folder.to"
                  class="block rounded-sm px-2 py-1.5 wrap-anywhere outline-none data-highlighted:bg-accent"
                >{{ folder.name }}</RouterLink>
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenuPortal>
        </DropdownMenuRoot>
      </li>
      <li
        v-for="folder in visible"
        :key="folder.id"
        class="flex min-w-0 items-center gap-1"
      >
        <ChevronRight
          aria-hidden="true"
          class="size-3.5 shrink-0"
        />
        <RouterLink
          :to="folder.to"
          :title="folder.name"
          aria-current-value="false"
          class="truncate rounded-sm px-1 hover:text-foreground hover:underline focus-visible:outline-2 focus-visible:outline-ring"
        >{{ folder.name }}</RouterLink>
      </li>
      <li class="flex min-w-0 items-center gap-1">
        <ChevronRight
          aria-hidden="true"
          class="size-3.5 shrink-0"
        />
        <span
          aria-current="page"
          :title="current"
          class="truncate font-medium text-foreground"
        >{{ current }}</span>
      </li>
    </ol>
  </nav>
</template>
