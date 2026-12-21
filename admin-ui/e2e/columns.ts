import type { Locator } from '@playwright/test'

/** Picks a type in the open Add column dialog and returns to the column details. */
export async function chooseColumnType(dialog: Locator, type: string) {
  await dialog.getByRole('button', { name: 'Change type', exact: true }).click()
  await dialog.getByLabel('Search all types').fill(type)
  await dialog.getByRole('button', { name: type, exact: true }).click()
}
