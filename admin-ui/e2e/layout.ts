import { expect, type Locator } from '@playwright/test'

/** Fails when the dialog, a panel or any control is clipped or needs scrolling, except inside `allowed`. */
export async function expectFits(dialog: Locator, allowed = '') {
  await expect.poll(() => dialog.evaluate((root, allowed) => {
    const problems: string[] = []
    const frame = root.getBoundingClientRect()
    if (frame.top < 0 || frame.left < 0 || frame.bottom > innerHeight || frame.right > innerWidth) problems.push('dialog outside the viewport')
    for (const element of [root, ...root.querySelectorAll('*')]) {
      const style = getComputedStyle(element)
      const scrolls = element === root || /auto|scroll/.test(style.overflowX + style.overflowY)
      if (allowed && element.closest(allowed)) continue
      if (scrolls && !element.matches('input') && (element.scrollHeight > element.clientHeight + 1 || element.scrollWidth > element.clientWidth + 1)) {
        problems.push(`overflow in ${element.className.toString().slice(0, 60)} ${element.scrollWidth}x${element.scrollHeight} > ${element.clientWidth}x${element.clientHeight}`)
      }
      if (!element.matches('button, input')) continue
      const box = element.getBoundingClientRect()
      if (!box.width) continue
      if (box.top < frame.top || box.bottom > frame.bottom || box.left < frame.left || box.right > frame.right) problems.push(`clipped ${element.textContent || element.getAttribute('aria-label')}`)
      if (element.matches('button') && (element.scrollHeight > element.clientHeight + 1 || element.scrollWidth > element.clientWidth + 1)) problems.push(`text overflow in ${element.textContent}`)
    }
    return problems
  }, allowed)).toEqual([])
}
