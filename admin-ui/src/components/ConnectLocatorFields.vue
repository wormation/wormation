<script setup lang="ts">
import { Input } from '@/components/ui/input'
import type { ConnectLocator } from '@/gen/wormation/v1/credential_pb'

const value = defineModel<ConnectLocator>({ required: true })
</script>

<template>
  <div class="grid gap-2">
    <p class="text-xs text-muted-foreground">
      Use a running, synced 1Password Connect server. Copy the vault and item IDs from the item link
      (v and i). For the field ID, use the field’s id in 1Password CLI item JSON, not its label or value.
    </p>
    <label>Vault ID<Input v-model="value.vaultId" /></label>
    <label>Item ID<Input v-model="value.itemId" /></label>
    <label>Field ID<Input v-model="value.fieldId" /></label>
  </div>
</template>
