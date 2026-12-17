// Antora handles clicks and the active path. Expose that state to assistive
// technology and let the theme collapse the top-level lists as well.
document.querySelectorAll('.nav-menu .nav-item').forEach((section, index) => {
  const toggle = section.querySelector(':scope > .nav-item-toggle')
  const label = section.querySelector(':scope > :is(.nav-text, .nav-link)')
  const list = section.querySelector(':scope > .nav-list')
  if (!toggle || !label || !list) return

  // Resolve the module from its overview even when Antora emits just "index.html".
  if (section.dataset.depth === '1') {
    const overview = list.querySelector(':scope > .nav-item:first-child > a.nav-link')
    const module = overview?.pathname.match(/\/([^/]+)\/index\.html$/)?.[1]
    if (module) {
      label.dataset.section = module
      overview.dataset.section = module
    }
  }

  list.id ||= `docs-nav-section-${index + 1}`
  toggle.setAttribute('aria-label', label.textContent.trim())
  toggle.setAttribute('aria-controls', list.id)
  const updateExpanded = () =>
    toggle.setAttribute('aria-expanded', String(section.classList.contains('is-active')))
  updateExpanded()
  new MutationObserver(updateExpanded).observe(section, { attributeFilter: ['class'] })
})

// Add the reading width control beside Antora's version picker.
const breadcrumbs = document.querySelector('.toolbar .breadcrumbs')
if (breadcrumbs) {
  const group = document.createElement('div')
  group.className = 'docs-width'
  group.setAttribute('role', 'group')
  group.setAttribute('aria-label', 'Article width')
  const root = document.documentElement
  for (const [width, label] of [['centered', '70%'], ['full', 'Full width']]) {
    const button = document.createElement('button')
    button.type = 'button'
    button.textContent = label
    button.setAttribute('aria-pressed', String(width === (root.dataset.docsWidth || 'centered')))
    button.addEventListener('click', () => {
      root.dataset.docsWidth = width
      for (const item of group.children) item.setAttribute('aria-pressed', String(item === button))
      try {
        localStorage.setItem('wormation-docs-width', width)
      } catch {
        // The current page still works when storage is disabled.
      }
    })
    group.append(button)
  }
  breadcrumbs.after(group)
}

// Antora toggles both version lists on click but leaves the sidebar trigger
// out of the tab order. Keep the existing behavior for pointer users.
for (const picker of document.querySelectorAll('.page-versions, .nav-panel-explore')) {
  const toggle = picker.querySelector('.version-menu-toggle, .context')
  if (!toggle) continue
  if (!toggle.matches('button')) {
    toggle.tabIndex = 0
    toggle.setAttribute('role', 'button')
    toggle.addEventListener('keydown', event => {
      if (event.key === 'Enter' || event.key === ' ') {
        event.preventDefault()
        toggle.click()
      }
    })
  }
  const expanded = () => picker.classList.contains('is-active')
  const update = () => toggle.setAttribute('aria-expanded', String(expanded()))
  update()
  new MutationObserver(update).observe(picker, { attributeFilter: ['class'] })
  picker.addEventListener('keydown', event => {
    if (event.key === 'Escape' && expanded()) {
      toggle.click()
      toggle.focus()
    }
  })
}
