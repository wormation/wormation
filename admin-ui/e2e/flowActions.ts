import type { Page } from '@playwright/test'

export const moreButton = (page: Page) => page.getByRole('button', { name: 'More flow actions', exact: true })

/** Chooses an item from the flow toolbar's More menu. */
export async function chooseFlowAction(page: Page, name: string) {
  await moreButton(page).click()
  await page.getByRole('menuitem', { name, exact: true }).click()
}

/** Turns on autosave from the More menu and closes the menu. */
export async function enableAutosave(page: Page) {
  await moreButton(page).click()
  await page.getByRole('menuitemcheckbox', { name: 'Autosave draft' }).click()
  await page.keyboard.press('Escape')
}
