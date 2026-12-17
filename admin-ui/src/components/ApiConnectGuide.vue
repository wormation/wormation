<script setup lang="ts">
import { Bot, Braces, Check, Copy, ExternalLink, SquareTerminal, Webhook } from '@lucide/vue'
import { computed, ref, watch, type Component } from 'vue'

import CodeSnippet from '@/components/CodeSnippet.vue'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { ToggleGroup, ToggleGroupItem } from '@/components/ui/toggle-group'
import { apiSurfaces, scopeDescriptions, type ApiId } from '@/lib/apiAccess'
import { notifyError } from '@/lib/errorNotifications'

const apis = apiSurfaces(window.location.origin)
const icons: Record<ApiId, Component> = { mcp: Bot, grpc: Braces, cli: SquareTerminal, webhook: Webhook }

const selectedApi = ref<ApiId>('grpc')
const api = computed(() => apis.find((entry) => entry.id === selectedApi.value) ?? apis[0]!)
const selectedSnippet = ref(api.value.snippets[0]!.id)
const snippet = computed(() => api.value.snippets.find((entry) => entry.id === selectedSnippet.value) ?? api.value.snippets[0]!)

watch(selectedApi, () => {
  selectedSnippet.value = api.value.snippets[0]!.id
})

const endpointCopied = ref(false)
async function copyEndpoint() {
  try {
    await navigator.clipboard.writeText(api.value.endpoint)
    endpointCopied.value = true
    setTimeout(() => (endpointCopied.value = false), 1800)
  } catch {
    notifyError('Could not copy the endpoint', { message: 'Check whether this browser allows clipboard access.' })
  }
}
</script>

<template>
  <section
    aria-labelledby="available-apis"
    class="space-y-4"
  >
    <div>
      <h2
        id="available-apis"
        class="text-lg font-semibold"
      >
        Available APIs
      </h2>
      <p class="text-sm text-muted-foreground">
        Choose an API to see its bearer token setup. Access depends on the scopes you select.
      </p>
    </div>

    <div
      class="grid gap-3 sm:grid-cols-2 lg:grid-cols-4"
      role="radiogroup"
      aria-label="API"
    >
      <button
        v-for="entry in apis"
        :key="entry.id"
        type="button"
        role="radio"
        :aria-checked="selectedApi === entry.id"
        class="group flex flex-col gap-3 rounded-xl border bg-card p-4 text-left transition hover:border-primary/50 hover:shadow-sm focus-visible:ring-3 focus-visible:ring-ring/50 focus-visible:outline-none"
        :class="selectedApi === entry.id ? 'border-primary ring-1 ring-primary shadow-sm' : ''"
        @click="selectedApi = entry.id"
      >
        <span class="flex items-center justify-between">
          <span
            class="flex size-9 items-center justify-center rounded-lg transition"
            :class="selectedApi === entry.id ? 'bg-primary text-primary-foreground' : 'bg-muted text-foreground group-hover:bg-primary/10'"
          >
            <component
              :is="icons[entry.id]"
              class="size-5"
              aria-hidden="true"
            />
          </span>
          <span class="text-[11px] font-medium tracking-wide text-muted-foreground uppercase">{{ entry.protocol }}</span>
        </span>
        <span>
          <span class="block font-semibold">{{ entry.name }}</span>
          <span class="block text-sm text-muted-foreground">{{ entry.tagline }}</span>
        </span>
      </button>
    </div>

    <div class="grid gap-5 rounded-xl border bg-muted/30 p-5 lg:grid-cols-[minmax(0,2fr)_minmax(0,3fr)]">
      <div class="space-y-4">
        <div class="space-y-1">
          <h3 class="flex items-center gap-2 font-semibold">
            <component
              :is="icons[api.id]"
              class="size-4"
              aria-hidden="true"
            />
            {{ api.name }}
          </h3>
          <p class="text-sm text-muted-foreground">
            {{ api.description }}
          </p>
        </div>

        <dl class="space-y-3 text-sm">
          <div>
            <dt class="mb-1 text-xs font-medium text-muted-foreground">
              Endpoint
            </dt>
            <dd class="flex items-center gap-1 rounded-md border bg-background py-1 pr-1 pl-2.5">
              <code class="min-w-0 flex-1 truncate font-mono text-xs">{{ api.endpoint }}</code>
              <Button
                variant="ghost"
                size="icon-sm"
                class="size-7"
                :aria-label="`Copy ${api.name} endpoint`"
                @click="copyEndpoint"
              >
                <Check
                  v-if="endpointCopied"
                  class="text-emerald-600"
                />
                <Copy v-else />
              </Button>
            </dd>
          </div>
          <div>
            <dt class="mb-1 text-xs font-medium text-muted-foreground">
              Works with
            </dt>
            <dd>{{ api.audience }}</dd>
          </div>
          <div>
            <dt class="mb-1.5 text-xs font-medium text-muted-foreground">
              Typical scopes
            </dt>
            <dd class="flex flex-wrap gap-1.5">
              <Badge
                v-for="scope in api.scopes"
                :key="scope"
                variant="outline"
                class="bg-background font-mono"
                :title="scopeDescriptions[scope]"
              >
                {{ scope }}
              </Badge>
            </dd>
          </div>
        </dl>

        <Button
          as="a"
          :href="api.docs"
          target="_blank"
          rel="noopener noreferrer"
          variant="link"
          size="sm"
          class="h-auto px-0"
        >
          <ExternalLink aria-hidden="true" /> Read the {{ api.name }} guide
        </Button>
      </div>

      <div class="min-w-0 space-y-3">
        <ToggleGroup
          v-if="api.snippets.length > 1"
          type="single"
          variant="outline"
          size="sm"
          :spacing="1.5"
          class="w-full flex-wrap justify-start"
          :model-value="selectedSnippet"
          aria-label="Client"
          @update:model-value="(value) => value && (selectedSnippet = value as string)"
        >
          <ToggleGroupItem
            v-for="entry in api.snippets"
            :key="entry.id"
            :value="entry.id"
            class="rounded-full bg-background px-3 data-[state=on]:border-primary data-[state=on]:bg-primary data-[state=on]:text-primary-foreground"
          >
            {{ entry.label }}
          </ToggleGroupItem>
        </ToggleGroup>
        <CodeSnippet
          :key="`${api.id}:${snippet.id}`"
          :code="snippet.code"
          :language="snippet.language"
          :file="snippet.file"
        />
        <p class="text-xs text-muted-foreground">
          {{ snippet.hint }}
        </p>
      </div>
    </div>
  </section>
</template>
