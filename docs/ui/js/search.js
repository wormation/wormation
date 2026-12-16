(() => {
  const dialog = document.querySelector('#docs-search')
  if (!dialog) return

  const trigger = document.querySelector('.docs-search-trigger')
  const input = dialog.querySelector('input')
  const results = dialog.querySelector('.search-results')
  const status = dialog.querySelector('[role="status"]')
  const home = new URL(dialog.dataset.home, document.baseURI)
  let index, loading

  // Keep the most relevant section per page so long references don't crowd out other pages.
  function matches(query, terms) {
    const pages = new Map()
    for (const entry of index) {
      const title = entry.title.toLowerCase()
      const heading = entry.heading.toLowerCase()
      const text = entry.text.toLowerCase()
      if (!terms.every(term => heading.includes(term) || title.includes(term) || text.includes(term))) continue
      const score = (heading === query ? 100 : heading.includes(query) ? 50 : 0)
        + (title === query ? 40 : title.includes(query) ? 20 : 0)
        + (text.includes(query) ? 10 : 0)
        + terms.filter(term => heading.includes(term) || title.includes(term)).length
      const page = entry.href.split('#')[0]
      if (!pages.has(page) || pages.get(page).score < score) pages.set(page, { entry, score })
    }
    return [...pages.values()].sort((a, b) => b.score - a.score)
  }

  function render() {
    if (!index) return
    results.replaceChildren()
    const query = input.value.trim().toLowerCase()
    if (!query) {
      status.textContent = 'Search titles, sections and page text'
      return
    }
    const terms = query.split(/\s+/)
    const hits = matches(query, terms)
    status.textContent = hits.length ? `${hits.length} matching ${hits.length === 1 ? 'page' : 'pages'}` : 'No results. Try another term.'
    for (const { entry } of hits) {
      const link = document.createElement('a')
      link.href = new URL(entry.href, home)
      const title = document.createElement('strong')
      title.textContent = entry.title === entry.heading ? entry.title : `${entry.title} › ${entry.heading}`
      const snippet = document.createElement('span')
      const text = entry.text.toLowerCase()
      const match = text.includes(query) ? query : terms.find(term => text.includes(term))
      const position = match ? text.indexOf(match) : 0
      const start = Math.max(0, position - 48)
      const end = start + 165
      if (start) snippet.append('…')
      if (match) {
        const mark = document.createElement('mark')
        mark.textContent = entry.text.slice(position, position + match.length)
        snippet.append(entry.text.slice(start, position), mark, entry.text.slice(position + match.length, end))
      } else {
        snippet.append(entry.text.slice(start, end))
      }
      if (entry.text.length > end) snippet.append('…')
      link.append(title, snippet)
      results.append(link)
    }
    results.scrollTop = 0
  }

  function openSearch() {
    dialog.showModal()
    input.select()
    if (index || loading) return
    loading = true
    status.textContent = 'Loading…'
    const script = document.createElement('script')
    script.src = new URL('search-index.js', home)
    script.onload = () => {
      index = window.wormationSearchIndex
      render()
    }
    script.onerror = () => {
      loading = false
      status.textContent = 'Could not load search. Reopen to retry.'
    }
    document.head.append(script)
  }

  trigger.hidden = false
  if (/Mac|iPhone|iPad/.test(navigator.platform)) trigger.querySelector('kbd').textContent = '⌘ K'
  trigger.addEventListener('click', openSearch)
  document.addEventListener('keydown', event => {
    if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'k') {
      event.preventDefault()
      openSearch()
    }
  })
  input.addEventListener('input', render)
  dialog.addEventListener('keydown', event => {
    const current = event.target
    if (current === input && event.key === 'Enter') results.firstElementChild?.click()
    if (current !== input && !results.contains(current)) return
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault()
      const down = event.key === 'ArrowDown'
      const next = current === input
        ? (down ? results.firstElementChild : results.lastElementChild)
        : (down ? current.nextElementSibling : current.previousElementSibling)
      if (next) next.focus()
      else input.focus()
    }
  })
  dialog.querySelector('button').addEventListener('click', () => dialog.close())
  dialog.addEventListener('click', event => {
    if (event.target === dialog || event.target.closest('a')) dialog.close()
  })
})()
