<script setup lang="ts">
import { computed, ref } from 'vue'
import RichTextBody from '@/components/RichTextBody.vue'
import RichTextEditor from '@/components/RichTextEditor.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import type { RichTextPanel } from '@/lib/dashboards'

const props = defineProps<{ panel: RichTextPanel }>()
const emit = defineEmits<{ save: [panel: RichTextPanel]; close: [] }>()
const draft = ref({ ...props.panel })
const titleValid = computed(() => {
  const length = Array.from(draft.value.title.trim()).length
  return length > 0 && length <= 120
})
const descriptionValid = computed(() => Array.from(draft.value.description).length <= 500)
const hasBody = computed(() => draft.value.text.trim().length > 0)
</script>

<template>
  <Dialog
    open
    @update:open="!$event && emit('close')"
  >
    <DialogContent class="flex max-h-[92dvh] flex-col sm:max-w-4xl">
      <DialogHeader>
        <DialogTitle>Edit Rich Text</DialogTitle>
        <DialogDescription>Anyone who can read this dashboard can see this text. Leave out secrets.</DialogDescription>
      </DialogHeader>
      <div class="min-h-0 space-y-4 overflow-auto p-1">
        <div class="grid gap-3 sm:grid-cols-2">
          <div class="space-y-2">
            <Label for="rich-text-title">Title</Label>
            <Input
              id="rich-text-title"
              v-model="draft.title"
              :aria-invalid="!titleValid"
            />
            <p
              v-if="!titleValid"
              class="text-xs text-destructive"
            >
              Enter a title of 1 to 120 characters.
            </p>
          </div>
          <div class="space-y-2">
            <Label for="rich-text-description">Description (optional)</Label>
            <Input
              id="rich-text-description"
              v-model="draft.description"
              :aria-invalid="!descriptionValid"
            />
            <p
              v-if="!descriptionValid"
              class="text-xs text-destructive"
            >
              Use at most 500 characters.
            </p>
          </div>
        </div>
        <label class="flex items-center gap-2 text-sm">
          <input
            v-model="draft.hide_header"
            type="checkbox"
          > Hide panel header
        </label>
        <div class="grid gap-4 md:grid-cols-2">
          <RichTextEditor
            v-model:text="draft.text"
            class="min-w-0"
            label="Panel"
            mode-key="wormation.dashboard.text.mode"
            placeholder="Explain what these numbers mean…"
          />
          <section class="min-w-0 rounded-lg border bg-card">
            <h3 class="border-b px-4 py-2.5 text-sm font-medium">
              Preview
            </h3>
            <RichTextBody
              v-if="hasBody"
              :text="draft.text"
              class="select-text overflow-auto p-4 text-sm leading-relaxed"
            />
            <p
              v-else
              class="p-4 text-sm text-muted-foreground"
            >
              Enter text to preview and apply this panel.
            </p>
          </section>
        </div>
      </div>
      <DialogFooter>
        <Button
          variant="outline"
          @click="emit('close')"
        >
          Cancel
        </Button>
        <Button
          :disabled="!titleValid || !descriptionValid || !hasBody"
          @click="emit('save', draft); emit('close')"
        >
          Apply
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
