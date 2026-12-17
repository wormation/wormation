const choices = Array.from(document.querySelectorAll('input[data-preset]'))
const approve = document.querySelector('button[value="approve"]')
function update() {
  const count = choices.filter(choice => choice.checked).length
  approve.disabled = count === 0
  approve.textContent = `Authorize (${count})`
}
for (const preset of ['inspect', 'edit']) {
  document.getElementById(preset).addEventListener('click', () => {
    for (const choice of choices) {
      choice.checked = choice.dataset.preset === 'inspect' || choice.dataset.preset === preset
    }
    update()
  })
}
document.querySelector('form').addEventListener('change', update)
update()
