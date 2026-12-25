<script setup lang="ts">
import { onScopeDispose, ref, useId, watch, watchEffect } from 'vue'

import { modePreference, nodeDensity, type Preferences } from '@/appearance/preferences'
import CornerRadiusSelect from '@/components/CornerRadiusSelect.vue'
import SchemeSelect from '@/components/SchemeSelect.vue'
import SimpleSelect from '@/components/SimpleSelect.vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { useAppearanceStore } from '@/stores/appearance'

const open = defineModel<boolean>('open', { required: true })
const emit = defineEmits<{ closeAutoFocus: [event: Event] }>()
const appearance = useAppearanceStore()
const modeId = useId()
const densityId = useId()
const modeOptions = [
  { value: 'system', label: 'System' },
  { value: 'light', label: 'Light' },
  { value: 'dark', label: 'Dark' },
]
const densityOptions = [
  { value: 'comfortable', label: 'Comfortable' },
  { value: 'compact', label: 'Compact' },
]

const draft = ref<Preferences>({ mode: 'system' })
const previewMode = ref<'light' | 'dark'>()

watch(open, (visible) => {
  if (visible) {
    draft.value = { ...appearance.preferences }
    if (!appearance.lightSchemes.some(s => s.id === draft.value.lightScheme)) draft.value.lightScheme = undefined
    if (!appearance.darkSchemes.some(s => s.id === draft.value.darkScheme)) draft.value.darkScheme = undefined
    previewMode.value = undefined
  }
}, { immediate: true })

watchEffect(() => {
  appearance.personalPreview = open.value
    ? { ...draft.value, mode: previewMode.value ?? draft.value.mode }
    : undefined
})
onScopeDispose(() => {
  appearance.personalPreview = undefined
})

function selectScheme(mode: 'light' | 'dark', value?: string) {
  if (mode === 'light') draft.value.lightScheme = appearance.lightSchemes.find(({ id }) => id === value)?.id
  else draft.value.darkScheme = appearance.darkSchemes.find(({ id }) => id === value)?.id
  previewMode.value = mode
}

function save() {
  appearance.setPreferences({ ...draft.value })
  open.value = false
}
</script>

<template>
  <Dialog v-model:open="open">
    <DialogContent
      class="max-h-[calc(100dvh-2rem)] overflow-y-auto motion-reduce:animate-none"
      @close-auto-focus="emit('closeAutoFocus', $event)"
    >
      <DialogHeader>
        <DialogTitle>Appearance</DialogTitle>
        <DialogDescription>Preview changes in this tab. Save to use them in this browser.</DialogDescription>
      </DialogHeader>
      <div class="grid gap-4">
        <div class="grid gap-1.5">
          <label
            :for="modeId"
            class="text-sm font-medium"
          >Mode</label>
          <SimpleSelect
            :id="modeId"
            :model-value="draft.mode"
            :options="modeOptions"
            @update:model-value="draft.mode = modePreference($event); previewMode = undefined"
          />
          <p class="text-xs text-muted-foreground">
            System follows your device’s light or dark setting.
          </p>
        </div>
        <SchemeSelect
          :model-value="draft.lightScheme"
          label="Light scheme"
          :schemes="appearance.lightSchemes"
          :platform-default="appearance.defaults.light"
          @update:model-value="selectScheme('light', $event)"
        />
        <SchemeSelect
          :model-value="draft.darkScheme"
          label="Dark scheme"
          :schemes="appearance.darkSchemes"
          :platform-default="appearance.defaults.dark"
          @update:model-value="selectScheme('dark', $event)"
        />
        <CornerRadiusSelect
          v-model="draft.radius"
          label="Corner radius"
          :platform-default="appearance.defaults.radius"
        />
        <div class="grid gap-1.5">
          <label
            :for="densityId"
            class="text-sm font-medium"
          >Node list density</label>
          <SimpleSelect
            :id="densityId"
            :model-value="draft.nodeDensity ?? 'comfortable'"
            :options="densityOptions"
            @update:model-value="draft.nodeDensity = nodeDensity($event)"
          />
          <p class="text-xs text-muted-foreground">
            Compact shows more nodes at once in the flow editor and moves descriptions to tooltips.
          </p>
        </div>
        <p
          class="text-sm text-muted-foreground"
          role="status"
        >
          Previewing {{ appearance.resolved.scheme.label }} ({{ appearance.resolved.mode }}).
          <template v-if="previewMode && previewMode !== draft.mode">
            Saving keeps {{ draft.mode === 'system' ? 'System' : draft.mode }} mode.
          </template>
        </p>
      </div>
      <DialogFooter>
        <Button
          variant="ghost"
          class="sm:mr-auto"
          @click="draft = { mode: 'system' }; previewMode = undefined"
        >
          Reset to defaults
        </Button>
        <Button
          variant="outline"
          @click="open = false"
        >
          Cancel
        </Button>
        <Button @click="save">
          Save changes
        </Button>
      </DialogFooter>
    </DialogContent>
  </Dialog>
</template>
