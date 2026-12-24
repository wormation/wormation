const profiles = Array.from(document.querySelectorAll('button[data-tools]'))
const choices = Array.from(document.querySelectorAll('.tools input'))
const confirmations = Array.from(document.querySelectorAll('input[data-scope]'))
const requested = Array.from(document.querySelectorAll('#requested code'), code => code.textContent)
const approve = document.querySelector('button[value="approve"]')
const search = document.getElementById('filter')

function update() {
  const selected = choices.filter(choice => choice.checked)
  const profile = profiles.find(button => button.getAttribute('aria-pressed') === 'true')
  document.getElementById('selection').textContent =
    `${profile?.textContent ?? 'Custom'} (${selected.length} of ${choices.length})`
  const missing = confirmations.filter(box => !box.checked).map(box => box.dataset.scope)
  const required = missing.filter(scope => selected.some(choice =>
    choice.parentElement.querySelector('.scopes').textContent.split(' ').includes(scope)))
  const noScope = requested.every(scope => missing.includes(scope))
  approve.disabled = !selected.length || required.length > 0 || noScope
  approve.textContent = `Authorize (${selected.length})`
  document.getElementById('notice').textContent = required.length
    ? `Confirm ${required.join(' and ')} or uncheck the tools that require it.`
    : noScope ? 'Confirm at least one requested permission to continue.'
    : missing.length ? `Excluded unless confirmed: ${missing.join(', ')}.` : ''
}

for (const button of profiles) {
  button.addEventListener('click', () => {
    const names = new Set(button.dataset.tools.split(' '))
    for (const choice of choices) choice.checked = names.has(choice.name)
    for (const box of confirmations) box.checked = false
    for (const other of profiles) other.setAttribute('aria-pressed', String(other === button))
    update()
  })
}
document.querySelector('.tools').addEventListener('change', () => {
  for (const button of profiles) button.setAttribute('aria-pressed', 'false')
})
document.querySelector('form').addEventListener('change', update)
search.addEventListener('keydown', event => {
  if (event.key === 'Enter') event.preventDefault()
})
search.addEventListener('input', () => {
  const term = search.value.trim().toLowerCase()
  for (const group of document.querySelectorAll('.tools section')) {
    const category = group.querySelector('h3').textContent.toLowerCase()
    for (const label of group.querySelectorAll('label')) {
      label.hidden = !category.includes(term) && !label.textContent.toLowerCase().includes(term)
    }
    group.hidden = !group.querySelector('label:not([hidden])')
  }
  document.getElementById('empty').hidden = Boolean(document.querySelector('.tools section:not([hidden])'))
})
window.addEventListener('pageshow', () => {
  for (const box of confirmations) box.checked = false
  update()
})
update()
