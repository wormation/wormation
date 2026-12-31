<script setup lang="ts">
import { computed } from 'vue'
import { useRouter } from 'vue-router'

import { adminSettingsPath, navigation, visibleAdminSettings } from '@/lib/navigation'
import { useAuthStore } from '@/stores/auth'

import { guideHref, opensGuideInPlace, topics, type GuideTopicId } from './topics'

const props = defineProps<{ active?: GuideTopicId }>()
const emit = defineEmits<{ select: [topic: GuideTopicId] }>()
const auth = useAuthStore()
const router = useRouter()

interface Entry {
  topic: GuideTopicId
  label: string
  children?: Entry[]
}

function entry(topic: GuideTopicId): Entry {
  return { topic, label: topics[topic].title }
}

const groups = computed(() => {
  const primary: Entry[] = []
  const account: Entry[] = []
  if (auth.loggedIn) {
    for (const item of navigation) {
      if (!item.visible(auth)) continue
      const topic = router.resolve(item.to).meta.help
      if (!topic) continue
      const current: Entry = { topic, label: item.label }
      if (topic === 'flows') {
        current.children = [entry('flow'), entry('flow-archive')]
        if (auth.operator) current.children.push(entry('flow-health'))
        current.children.push(entry('flow-webhooks'), entry('flow-schedules'), entry('flow-updates'), entry('data-flow-map'))
      }
      if (topic === 'tables') current.children = [entry('internal-table')]
      if (topic === 'library' && auth.editor) current.children = [entry('package-draft')]
      if (item.to === adminSettingsPath) {
        current.children = visibleAdminSettings(auth).map(({ path, label }) => ({ topic: path, label }))
      }
      const group = item.group === 'primary' ? primary : account
      group.push(current)
    }
    account.push(entry('account'))
  }
  const access = [entry('login'), entry('invite')]
  if (import.meta.env.DEV) access.push(entry('dev-icons'))
  return [
    { title: 'Main navigation', items: primary },
    { title: 'Account menu', items: account },
    { title: 'Sign-in and access', items: access },
  ].filter(({ items }) => items.length)
})

function select(event: MouseEvent, topic: GuideTopicId) {
  if (!opensGuideInPlace(event)) return
  event.preventDefault()
  emit('select', topic)
}

const linkClass = 'block rounded-md px-2.5 py-1.5 leading-snug text-muted-foreground hover:bg-accent hover:text-accent-foreground focus-visible:outline-2 focus-visible:outline-ring aria-[current=page]:bg-accent aria-[current=page]:font-semibold aria-[current=page]:text-accent-foreground'
</script>

<template>
  <nav
    id="guide-navigation"
    aria-label="User Guide topics"
    class="space-y-4 p-3 text-sm"
  >
    <a
      :href="guideHref({ topic: 'home' })"
      :aria-current="props.active === 'home' ? 'page' : undefined"
      :class="linkClass"
      @click="select($event, 'home')"
    >Guide contents</a>
    <div
      v-for="group in groups"
      :key="group.title"
    >
      <p class="px-2.5 pb-1 text-xs font-semibold text-muted-foreground">
        {{ group.title }}
      </p>
      <ul class="space-y-px">
        <li
          v-for="item in group.items"
          :key="item.topic"
        >
          <a
            :href="guideHref(item)"
            :aria-current="props.active === item.topic ? 'page' : undefined"
            :class="linkClass"
            @click="select($event, item.topic)"
          >{{ item.label }}</a>
          <ul
            v-if="item.children?.length"
            class="ml-3 border-l pl-1"
          >
            <li
              v-for="child in item.children"
              :key="child.topic"
            >
              <a
                :href="guideHref(child)"
                :aria-current="props.active === child.topic ? 'page' : undefined"
                :class="linkClass"
                @click="select($event, child.topic)"
              >{{ child.label }}</a>
            </li>
          </ul>
        </li>
      </ul>
    </div>
  </nav>
</template>
