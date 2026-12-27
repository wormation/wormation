<script setup lang="ts">
import { ChevronDown, CircleArrowUp, LogOut, Menu, Palette, ShieldAlert, User } from '@lucide/vue'
import { useMediaQuery, useResizeObserver } from '@vueuse/core'
import {
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuPortal,
  DropdownMenuRoot,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from 'reka-ui'
import { computed, ref, useTemplateRef, watch } from 'vue'
import { useRouter } from 'vue-router'

import { pluginClient, teamClient } from '@/api/client'
import AppearanceDialog from '@/components/AppearanceDialog.vue'
import AppLogo from '@/components/AppLogo.vue'
import QuickMenu from '@/components/QuickMenu.vue'
import TenantMenuItems from '@/components/TenantMenuItems.vue'
import TenantAvatar from '@/components/TenantAvatar.vue'
import { Button } from '@/components/ui/button'
import { Sheet, SheetClose, SheetContent, SheetHeader, SheetTitle, SheetTrigger } from '@/components/ui/sheet'
import GuideLink from '@/help/GuideLink.vue'
import { notifyError } from '@/lib/errorNotifications'
import { adminSettingsPath, navigation, primaryNavigation } from '@/lib/navigation'
import { useAuthStore } from '@/stores/auth'
import { useApprovalNotices } from '@/stores/approvalNotices'
import { useFlowStore } from '@/stores/flows'
import { toast } from 'vue-sonner'
import { useUpdatesStore } from '@/stores/updates'

const auth = useAuthStore()
const approvals = useApprovalNotices()
const flows = useFlowStore()
watch(() => auth.user, (user, _, cleanup) => {
  flows.devLinksEnabled = false
  if (!user || auth.needsTenantSelection) return
  const controller = new AbortController()
  let timer: number | undefined
  let previous: Record<string, string> | undefined
  let previousCompiling = false
  // Builds seen ready. The server may drop and reload them without a change.
  const loadedBuilds = new Map<string, string>()
  let keepPolling = false
  function parseBuild(revision: string) {
    const [sha = '', epoch = '', state = 'ready'] = revision.split(':')
    const normalized = state === 'pending' || state === 'compiling' || state === 'failed' ? state : 'ready'
    return { key: `${sha}:${epoch}`, sha, state: normalized }
  }
  async function checkCatalog() {
    try {
      const { pluginDevLinksEnabled, builds, compiling } = await pluginClient.getServerInfo({}, { signal: controller.signal })
      if (controller.signal.aborted) return
      flows.devLinksEnabled = pluginDevLinksEnabled
      flows.pluginsCompiling = compiling
      flows.compilingPackages = new Set(
        Object.entries(builds)
          .filter(([, revision]) => {
            const state = parseBuild(revision).state
            return state === 'pending' || state === 'compiling'
          })
          .map(([id]) => id),
      )
      keepPolling = pluginDevLinksEnabled || compiling
      let shouldReload = previousCompiling && !compiling
      const readyToasts: string[] = []
      if (previous) {
        const removed = Object.keys(previous).some(id => !(id in builds))
        if (removed) shouldReload = true
        for (const [id, revision] of Object.entries(builds)) {
          const prevRaw = previous[id]
          if (prevRaw === revision) continue
          const next = parseBuild(revision)
          const prev = prevRaw === undefined ? undefined : parseBuild(prevRaw)
          if (next.state === 'ready') {
            shouldReload = true
            const verb = prev && prev.sha === next.sha && prev.state !== 'ready' ? 'Loaded' : 'Rebuilt'
            if (loadedBuilds.get(id) !== next.key) readyToasts.push(`${verb} ${id} (sha ${next.sha.slice(0, 6)})`)
          } else if (next.state === 'pending' && prev?.key !== next.key) {
            shouldReload = true
          }
        }
        if (shouldReload) {
          await flows.loadNodeTypes(true)
          for (const message of readyToasts) toast.success(message)
        }
      }
      for (const [id, revision] of Object.entries(builds)) {
        const build = parseBuild(revision)
        if (build.state === 'ready') loadedBuilds.set(id, build.key)
      }
      previous = builds
      previousCompiling = compiling
    } catch {
      // Retry transient failures only on development installations.
    } finally {
      if (!controller.signal.aborted && keepPolling) timer = window.setTimeout(checkCatalog, 400)
    }
  }
  void checkCatalog()
  cleanup(() => {
    controller.abort()
    window.clearTimeout(timer)
  })
}, { immediate: true })
const updates = useUpdatesStore()
const indicator = computed(() => updates.indicator)
const router = useRouter()
const devDestination = { name: 'plugins', hash: '#linked-directories' }
function revealLinkedDirectories() {
  if (router.currentRoute.value.hash === devDestination.hash) {
    document.getElementById('linked-directories')?.scrollIntoView({ block: 'nearest' })
  }
}
// Match Tailwind's xl breakpoint so the primary labels and account controls fit on one row.
const wide = useMediaQuery('(min-width: 80rem)')
const primary = computed(() => primaryNavigation(auth))
const primaryNav = useTemplateRef('primaryNav')
const underline = ref<{ transform: string; width: string }>()

function positionUnderline() {
  const link = primaryNav.value?.querySelector<HTMLElement>('a[aria-current="page"]')
  underline.value = link?.offsetWidth
    ? { transform: `translateX(${link.offsetLeft}px)`, width: `${link.offsetWidth}px` }
    : undefined
}

watch([() => router.currentRoute.value.path, primary, () => approvals.badge], positionUnderline, { flush: 'post' })
useResizeObserver(primaryNav, positionUnderline)

const account = computed(() => navigation.filter((entry) => entry.group === 'account' && entry.visible(auth)))
const menuGroups = computed(() => [...primary.value, account.value])
const displayName = computed(() => auth.user?.displayName.trim() || auth.user?.email)
const initials = computed(() => auth.user?.displayName.trim().split(/\s+/).slice(0, 2)
  .map((word) => Array.from(word)[0]).join('').toLocaleUpperCase())

const showAppearance = ref(false)
const accountControls = useTemplateRef('accountControls')
const activeTenant = computed(() => auth.activeTenant?.name ?? 'Tenant')
const menuClass = 'z-50 max-h-(--reka-dropdown-menu-content-available-height) w-64 max-w-(--reka-dropdown-menu-content-available-width) overflow-y-auto rounded-md border bg-popover p-1 text-sm text-popover-foreground shadow-md'
const itemClass = 'flex cursor-default items-center gap-2 rounded-sm px-2 py-1.5 outline-none data-highlighted:bg-accent data-highlighted:text-accent-foreground [&>svg]:size-4 [&>svg]:shrink-0'

function restoreAccountFocus(event: Event) {
  event.preventDefault()
  accountControls.value?.querySelector<HTMLButtonElement>('#account-menu-button')?.focus()
}

watch(() => auth.user, async (user, _, invalidate) => {
  auth.tenants = []
  auth.loadingTenants = !!user && !auth.needsTenantSelection
  if (!user || auth.needsTenantSelection) return
  const controller = new AbortController()
  invalidate(() => controller.abort())
  try {
    const result = await teamClient.listTenants({}, { signal: controller.signal })
    if (!controller.signal.aborted) auth.tenants = result.tenants
  } catch (error) {
    if (!controller.signal.aborted) notifyError('Could not load tenants', { error })
  } finally {
    if (!controller.signal.aborted) auth.loadingTenants = false
  }
}, { immediate: true })

async function switchTenant(tenantId: string) {
  try {
    await auth.switchTenant(tenantId, '/flows')
  } catch (error) {
    notifyError('Could not switch tenants', { error })
  }
}

async function logout() {
  try {
    await auth.logout()
  } catch {
    notifyError('Could not complete sign-out on the server')
  }
  await router.push({ name: 'login' })
}
</script>

<template>
  <header
    v-if="auth.user"
    class="flex h-12 shrink-0 flex-nowrap items-center gap-2 border-b bg-[var(--app-header,transparent)] px-3 md:gap-4 md:px-5"
  >
    <span
      id="approval-count"
      class="sr-only"
      aria-live="polite"
    >{{ auth.operator && approvals.badge ? approvals.label : '' }}</span>
    <Sheet v-if="!wide">
      <SheetTrigger as-child>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label="Open navigation"
          class="relative"
          :aria-describedby="approvals.badge ? 'approval-count' : undefined"
        >
          <Menu />
          <span
            v-if="approvals.badge"
            aria-hidden="true"
            class="absolute -end-1 -top-1 rounded-full bg-primary px-1 text-[10px] font-semibold text-primary-foreground"
          >{{ approvals.badge }}</span>
        </Button>
      </SheetTrigger>
      <SheetContent
        side="left"
        class="overflow-y-auto motion-reduce:animate-none"
        :aria-describedby="undefined"
      >
        <SheetHeader>
          <SheetTitle>Navigation</SheetTitle>
        </SheetHeader>
        <nav
          aria-label="Main navigation"
          class="grid gap-1 px-3 pb-3 text-sm"
        >
          <template
            v-for="(entries, index) in menuGroups"
            :key="index"
          >
            <span
              v-if="index"
              data-nav-separator
              aria-hidden="true"
              class="mx-3 my-1 h-px bg-muted-foreground/35"
            />
            <RouterLink
              v-for="entry in entries"
              :key="entry.to"
              v-slot="{ href, navigate, isActive }"
              :to="entry.to"
              custom
            >
              <SheetClose as-child>
                <a
                  :href="href"
                  :aria-current="isActive ? 'page' : undefined"
                  :class="isActive ? 'bg-accent font-medium text-accent-foreground' : 'text-muted-foreground'"
                  class="flex items-center gap-3 rounded-md px-3 py-2 hover:bg-accent hover:text-accent-foreground focus-visible:outline-2 focus-visible:outline-ring"
                  @click="navigate"
                >
                  <component
                    :is="entry.icon"
                    class="size-4"
                    aria-hidden="true"
                  />
                  {{ entry.label }}
                  <span
                    v-if="entry.to === '/approvals' && approvals.badge"
                    class="rounded-full bg-primary px-1.5 text-xs text-primary-foreground"
                    :title="approvals.label"
                  >{{ approvals.badge }}</span>
                </a>
              </SheetClose>
            </RouterLink>
          </template>
        </nav>
      </SheetContent>
    </Sheet>

    <RouterLink
      to="/flows"
      class="shrink-0 rounded-sm focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:outline-ring"
    >
      <AppLogo variant="icon" />
    </RouterLink>

    <nav
      ref="primaryNav"
      class="@container relative hidden h-full min-w-0 flex-1 items-stretch gap-3 text-sm font-medium whitespace-nowrap xl:flex"
      aria-label="Main navigation"
    >
      <template
        v-for="(entries, index) in primary"
        :key="index"
      >
        <!-- The muted text color stays visible on schemes with their own header color. -->
        <span
          v-if="index"
          data-nav-separator
          aria-hidden="true"
          class="mx-0.5 h-4 w-px shrink-0 self-center bg-muted-foreground/35 @min-[59rem]:mx-1"
        />
        <RouterLink
          v-for="entry in entries"
          :key="entry.to"
          v-slot="{ href, navigate, isActive }"
          :to="entry.to"
          custom
        >
          <a
            :href="href"
            :aria-current="isActive ? 'page' : undefined"
            :class="isActive ? 'text-foreground' : 'text-muted-foreground'"
            class="flex items-center gap-1.5 rounded-sm hover:text-foreground focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring motion-safe:transition-colors"
            @click="navigate"
          >
            <component
              :is="entry.icon"
              class="hidden size-[15px] shrink-0 @min-[59rem]:block"
              aria-hidden="true"
            />
            {{ entry.label }}
            <span
              v-if="entry.to === '/approvals' && approvals.badge"
              class="rounded-full bg-primary px-1.5 text-xs text-primary-foreground"
              :title="approvals.label"
            >{{ approvals.badge }}</span>
          </a>
        </RouterLink>
      </template>
      <span
        v-if="underline"
        aria-hidden="true"
        class="pointer-events-none absolute -bottom-px left-0 h-0.5 bg-primary-text bg-[image:var(--nav-indicator,none)] motion-safe:transition-[transform,width] motion-safe:duration-200 motion-safe:ease-out"
        :style="underline"
      />
    </nav>

    <div
      ref="accountControls"
      class="ml-auto flex shrink-0 items-center gap-1"
    >
      <RouterLink
        v-if="indicator"
        to="/admin/settings/changelog"
        class="flex items-center gap-1 rounded-md px-1.5 py-1 text-xs font-medium hover:bg-accent focus-visible:outline-ring"
        :class="indicator.urgent ? 'text-destructive' : 'text-primary'"
        :title="indicator.label"
        :aria-label="indicator.label"
      >
        <component
          :is="indicator.urgent ? ShieldAlert : CircleArrowUp"
          class="size-4 shrink-0"
          aria-hidden="true"
        />
        <span
          v-if="indicator.warning"
          class="hidden sm:max-xl:inline 2xl:inline"
        >{{ indicator.warning }}</span>
        <span
          v-if="indicator.count"
          :class="{ 'hidden xl:max-2xl:inline': indicator.warning }"
        >{{ indicator.count }}<span
          v-if="!indicator.warning"
          class="hidden 2xl:inline"
        > {{ indicator.count === 1 ? 'update' : 'updates' }}</span></span>
      </RouterLink>
      <QuickMenu />
      <slot />
      <GuideLink icon-only />
      <DropdownMenuRoot v-if="wide && auth.tenants.length > 1">
        <DropdownMenuTrigger as-child>
          <Button
            variant="ghost"
            size="sm"
            class="max-w-40"
            :disabled="!!auth.switchingTenant"
            :aria-label="`Active tenant: ${activeTenant}`"
            :title="activeTenant"
          >
            <TenantAvatar
              v-if="auth.activeTenant"
              :tenant="auth.activeTenant"
              class="size-5"
            />
            <span class="truncate">{{ activeTenant }}</span>
            <ChevronDown class="size-3.5 text-muted-foreground" />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuPortal>
          <DropdownMenuContent
            :class="menuClass"
            align="end"
            :side-offset="6"
            :collision-padding="8"
          >
            <TenantMenuItems
              :tenants="auth.tenants"
              :active-tenant-id="auth.user.tenantId"
              :disabled="!!auth.switchingTenant"
              @select="switchTenant"
            />
          </DropdownMenuContent>
        </DropdownMenuPortal>
      </DropdownMenuRoot>

      <div class="relative">
        <DropdownMenuRoot>
          <DropdownMenuTrigger as-child>
            <Button
              id="account-menu-button"
              variant="ghost"
              size="sm"
              class="gap-1 px-1 has-[>svg]:px-1"
              aria-label="Account menu"
              :aria-description="flows.devLinksEnabled ? 'Dev Mode: local plugin links enabled' : undefined"
              :title="flows.devLinksEnabled ? 'Dev Mode: local plugin links enabled' : undefined"
            >
              <span
                class="relative grid size-7 place-items-center rounded-full bg-primary/10 text-xs font-semibold text-primary-text"
                aria-hidden="true"
              >
                <template v-if="initials">{{ initials }}</template>
                <User v-else />
                <span
                  v-if="flows.devLinksEnabled && !auth.administrator"
                  class="absolute right-0 bottom-0 size-2 rounded-full bg-amber-500 ring-2 ring-[var(--app-header,var(--background))]"
                />
              </span>
              <ChevronDown class="size-3.5 text-muted-foreground" />
            </Button>
          </DropdownMenuTrigger>
          <DropdownMenuPortal>
            <DropdownMenuContent
              :class="menuClass"
              align="end"
              :side-offset="6"
              :collision-padding="8"
              @close-auto-focus="showAppearance && $event.preventDefault()"
            >
              <DropdownMenuLabel class="px-2 py-1.5 wrap-anywhere">
                <div class="font-semibold">
                  {{ displayName }}
                </div>
                <div class="text-xs text-muted-foreground">
                  {{ auth.user.email }}
                </div>
                <div class="mt-1 text-xs text-muted-foreground capitalize">
                  {{ auth.user.role }}
                </div>
                <div
                  v-if="flows.devLinksEnabled && !auth.administrator"
                  class="mt-2 border-t pt-2 text-xs"
                >
                  <div class="flex items-center gap-1.5 font-medium">
                    <span class="size-2 rounded-full bg-amber-500" />
                    Dev Mode
                  </div>
                  <p class="mt-0.5 text-muted-foreground">
                    Local plugin links are enabled.
                  </p>
                </div>
              </DropdownMenuLabel>
              <DropdownMenuItem
                v-if="flows.devLinksEnabled && auth.administrator"
                :class="itemClass"
                as-child
              >
                <RouterLink
                  :to="devDestination"
                  @click="revealLinkedDirectories"
                >
                  <span class="size-2 rounded-full bg-amber-500" />
                  <span>Dev Mode<span class="block text-xs text-muted-foreground">Manage linked directories</span></span>
                </RouterLink>
              </DropdownMenuItem>
              <DropdownMenuSeparator class="my-1 h-px bg-border" />
              <DropdownMenuItem
                v-for="entry in account"
                :key="entry.to"
                :class="[itemClass, 'aria-[current=page]:bg-accent aria-[current=page]:font-medium']"
                as-child
              >
                <RouterLink
                  :to="entry.to"
                  :active-class="entry.to === adminSettingsPath ? 'bg-accent font-medium' : undefined"
                >
                  <component :is="entry.icon" />
                  {{ entry.label }}
                </RouterLink>
              </DropdownMenuItem>
              <DropdownMenuItem
                :class="itemClass"
                @select="showAppearance = true"
              >
                <Palette /> Appearance
              </DropdownMenuItem>
              <template v-if="!wide && auth.tenants.length > 1">
                <DropdownMenuSeparator class="my-1 h-px bg-border" />
                <TenantMenuItems
                  :tenants="auth.tenants"
                  :active-tenant-id="auth.user.tenantId"
                  :disabled="!!auth.switchingTenant"
                  @select="switchTenant"
                />
              </template>
              <DropdownMenuSeparator class="my-1 h-px bg-border" />
              <DropdownMenuItem
                :class="itemClass"
                @select="logout"
              >
                <LogOut /> Log out
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenuPortal>
        </DropdownMenuRoot>
        <RouterLink
          v-if="flows.devLinksEnabled && auth.administrator"
          :to="devDestination"
          aria-label="Dev Mode: manage linked directories"
          title="Dev Mode: manage linked directories"
          class="absolute -bottom-0.5 left-5 grid size-4 place-items-center rounded-full focus-visible:outline-2 focus-visible:outline-ring"
          @click="revealLinkedDirectories"
        >
          <span class="size-2.5 rounded-full bg-amber-500 ring-2 ring-[var(--app-header,var(--background))] hover:bg-amber-600" />
        </RouterLink>
      </div>
    </div>
    <AppearanceDialog
      v-model:open="showAppearance"
      @close-auto-focus="restoreAccountFocus"
    />
  </header>
</template>
