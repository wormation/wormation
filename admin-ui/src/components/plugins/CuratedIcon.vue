<script setup lang="ts">
import { Boxes, Code, FileText, Folder, House, ListTodo, MessageSquare, ShoppingCart } from '@lucide/vue'
import NodeIcon from '@/components/NodeIcon.vue'

defineProps<{ icon: string; category: string }>()
const categories: Record<string, typeof Boxes | undefined> = {
  commerce: ShoppingCart, communication: MessageSquare, content: FileText, development: Code,
  files: Folder, productivity: ListTodo, 'smart-home': House,
}
</script>

<template>
  <NodeIcon
    v-if="icon"
    :name="icon"
  />
  <component
    :is="categories[category] ?? Boxes"
    v-else
    aria-hidden="true"
  />
</template>
