// Fills in the latest release and the game list from GitHub. The page works
// without it: links fall back to the releases page.
const REPO = 'tomandesMSH/Universal-Save-Manager'
const PLUGINS = 'tomandesMSH/Universal-Save-Manager-Plugins'
const INDEX_URL = `https://raw.githubusercontent.com/${PLUGINS}/main/index.json`

const $ = (sel) => document.querySelector(sel)
const $$ = (sel) => [...document.querySelectorAll(sel)]

async function loadRelease() {
  try {
    const res = await fetch(`https://api.github.com/repos/${REPO}/releases/latest`)
    if (!res.ok) return
    const rel = await res.json()
    const version = rel.tag_name
    const find = (test) => rel.assets.find((a) => test(a.name))
    const setup = find((n) => n.endsWith('-setup.exe'))
    const portable = find((n) => n.endsWith('-Portable.exe'))
    $$('[data-version]').forEach((el) => (el.textContent = `Version ${version.replace(/^v/, '')}, free and open source`))
    if (setup) {
      $$('[data-download], [data-asset="setup"]').forEach((a) => (a.href = setup.browser_download_url))
    }
    if (portable) {
      $$('[data-asset="portable"]').forEach((a) => (a.href = portable.browser_download_url))
    }
  } catch {
    // offline or rate limited: keep the releases page links
  }
}

// "(the) Gnorp Apologue" and "The Binding of Isaac" sort by their main word.
const sortKey = (name) => name.toLowerCase().replace(/^\(the\)\s+|^the\s+/, '')

function gameItem(p) {
  const li = document.createElement('li')
  li.className = 'game'
  const h = document.createElement('h3')
  h.textContent = p.name
  const d = document.createElement('p')
  d.textContent = p.description
  const links = document.createElement('div')
  links.className = 'links'
  const plugin = document.createElement('a')
  plugin.href = `https://github.com/${PLUGINS}/blob/main/${p.file}`
  plugin.textContent = 'Plugin'
  links.append(plugin)
  if (p.steam_app_id) {
    const steam = document.createElement('a')
    steam.href = `https://store.steampowered.com/app/${p.steam_app_id}/`
    steam.textContent = 'Steam page'
    links.append(steam)
  }
  li.append(h, d, links)
  li.dataset.search = `${p.name} ${p.description}`.toLowerCase()
  return li
}

async function loadGames() {
  const list = $('[data-games]')
  const status = $('[data-games-status]')
  const search = $('[data-search]')
  let plugins
  try {
    const res = await fetch(INDEX_URL)
    if (!res.ok) throw new Error(res.status)
    plugins = (await res.json()).plugins
  } catch {
    status.innerHTML = ''
    status.append('The catalog could not be loaded. ')
    const a = document.createElement('a')
    a.href = `https://github.com/${PLUGINS}`
    a.textContent = 'See the list on GitHub'
    status.append(a, '.')
    return
  }
  plugins.sort((a, b) => sortKey(a.name).localeCompare(sortKey(b.name)))
  const items = plugins.map(gameItem)
  list.append(...items)
  const total = plugins.length
  $$('[data-game-count]').forEach((el) => (el.textContent = `${total} games`))

  const update = () => {
    const q = search.value.trim().toLowerCase()
    let shown = 0
    for (const li of items) {
      const hit = !q || li.dataset.search.includes(q)
      li.hidden = !hit
      if (hit) shown++
    }
    status.textContent = q
      ? `${shown} of ${total} games match "${search.value.trim()}".`
      : `${total} games, and more as plugins are added.`
  }
  search.addEventListener('input', update)
  update()
}

loadRelease()
loadGames()
