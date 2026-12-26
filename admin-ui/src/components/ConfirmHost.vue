<script setup lang="ts">
import {
  AlertDialog,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from '@/components/ui/alert-dialog'
import { Button } from '@/components/ui/button'
import { confirmState, settleConfirm } from '@/composables/useConfirm'
</script>

<template>
  <AlertDialog
    :open="confirmState.open"
    @update:open="(open) => !open && settleConfirm(false)"
  >
    <AlertDialogContent>
      <AlertDialogHeader>
        <AlertDialogTitle>{{ confirmState.title }}</AlertDialogTitle>
        <AlertDialogDescription class="[overflow-wrap:anywhere]">
          {{ confirmState.message }}
        </AlertDialogDescription>
      </AlertDialogHeader>
      <AlertDialogFooter>
        <AlertDialogCancel @click="settleConfirm(false)">
          {{ confirmState.cancelLabel ?? 'Cancel' }}
        </AlertDialogCancel>
        <Button
          v-if="confirmState.alternateLabel"
          variant="outline"
          @click="settleConfirm('alternate')"
        >
          {{ confirmState.alternateLabel }}
        </Button>
        <!-- A plain button: Reka's AlertDialogAction closes the dialog first, which
             would settle the promise as cancelled before this click is handled. -->
        <Button
          :variant="confirmState.destructive ? 'destructive' : 'default'"
          @click="settleConfirm(true)"
        >
          {{ confirmState.confirmLabel ?? 'Confirm' }}
        </Button>
      </AlertDialogFooter>
    </AlertDialogContent>
  </AlertDialog>
</template>
