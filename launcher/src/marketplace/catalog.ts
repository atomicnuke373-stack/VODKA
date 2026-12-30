import { convertFileSrc, invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { icons } from '../controls'
import { t } from '../i18n'
import { esc } from '../ui'
import { state } from '../state'
import { views } from '../views'
import { setNotice } from '../feedback'
import { confirmAction } from '../confirm'
import { flushPendingWrites } from '../flush'
import { saveConfig } from '../persistence'
import {
  canStage,
  featuredId,
  formatSize,
  installLabel,
  marketTabs,
  oneChoice,
  sourceAddress,
  validKey,
  type Detail,
  type Listing,
  type Preview,
  type Progress,
  type Receipt,
  type Results,
  type Section,
  type Source,
} from './model'

type ModAction = (action: () => Promise<unknown>, status?: string) => Promise<void>
type Owner = { change: ModAction; blocked(): boolean }
const tr = (label: string, ...args: (string | number)[]) => esc(t(label, ...args))
const page = () => document.querySelector<HTMLElement>('#mod-market')
function draw() {
  if (state.tab !== 'Mods') return
  const field = document.activeElement
  const editing = field instanceof HTMLInputElement && ['mc-search', 'mc-url'].includes(field.id)
  const selection = editing ? ([field.selectionStart, field.selectionEnd] as const) : null
  views.renderPane()
  if (
    selection &&
    document.activeElement instanceof HTMLInputElement &&
    document.activeElement.id === field?.id
  ) {
    document.activeElement.setSelectionRange(...selection)
  }
}
const say = (label: string, ...args: (string | number)[]) => setNotice(t(label, ...args))
const atTop = () => document.getElementById('canvas')?.scrollTo(0, 0)
const text = (value: unknown) => esc(String(value ?? '').replace(/[\u202a-\u202e\u2066-\u2069]/g, ''))
const protectedPath = () => JSON.stringify([state.config.paths.larpExe, state.config.paths.modsDir])
const stateKey = (item: Listing) => item.key.slice(0, 16)
const sourceOf = (item: Listing) => result?.sources.find((s) => s.id === stateKey(item))
const isGitHub = (item: Listing) => stateKey(item) === featuredId || sourceOf(item)?.format === 'github'
const supported = (item: Listing) => !item.adult && validKey(item.key)
const icon = (
  key: 'mods' | 'search' | 'settings' | 'refresh' | 'download' | 'info' | 'close' | 'check' | 'folder',
) => `<span class="mc-icon" aria-hidden="true">${icons[key]}</span>`

let section: Section = 'browse'
let result: Results | undefined
let receiptList: Receipt[] = []
let receiptError = ''
let detail: Detail | undefined
let previousDetail: Detail | undefined
let selected = ''
let loading = false
let sourceBusy = false
let pending = ''
let phase = ''
let lastProgress: Progress | undefined
let error = ''
let retryPage: number | undefined
let search = ''
let source = ''
let category = ''
let sort = 'newest'
let count = 1
let url = ''
let defaults: string[] | undefined
let searchTimer: number | undefined
let rootKey = ''
let initial = false
let browseGeneration = 0
let receiptGeneration = 0
let detailGeneration = 0
let detailBusy = false
let focus = ''
let lastY = 0
let imageIndex = 0
let cleared = false

function button(
  action: string,
  label: string,
  opt: {
    key?: string
    file?: string
    style?: string
    disabled?: boolean
    glyph?: Parameters<typeof icon>[0]
    id?: string
    toggle?: boolean
    title?: string
  } = {},
) {
  const attrs = [
    opt.id && `id="${esc(opt.id)}"`,
    opt.key && `data-key="${esc(opt.key)}"`,
    opt.file && `data-file="${esc(opt.file)}"`,
    opt.disabled && 'disabled',
    opt.toggle !== undefined && `aria-pressed="${opt.toggle}"`,
    opt.title && `aria-label="${esc(opt.title)}"`,
  ]
    .filter(Boolean)
    .join(' ')
  return `<button type="button" class="btn sm ${opt.style ?? ''}" data-mc="${action}" ${attrs}>
    ${opt.glyph ? icon(opt.glyph) : ''}<span>${tr(label)}</span></button>`
}

// Use the shell's tab strip, including its focus, underline and Q/E behavior.
export const marketTab = () => marketTabs[section]
export function selectMarketTab(label: string) {
  const target = (Object.keys(marketTabs) as Section[]).find((id) => marketTabs[id] === label)
  if (target && !pending) void switchTo(target).catch(failed)
}

function selector(id: string, label: string, current: string, entries: [string, string][]) {
  return `<span class="mc-select select-wrap"><select class="select-native" id="mc-${id}" aria-label="${tr(label)}">
    ${entries.map(([id, title]) => `<option value="${esc(id)}"${id === current ? ' selected' : ''}>${text(title)}</option>`).join('')}
  </select></span>`
}

function filters(data: Results) {
  const sources = data.sources.filter((s) => s.enabled)
  const categories = data.categories.map((c) => [c.name, t(c.name)] as [string, string])
  if (category && !categories.some(([id]) => id === category)) categories.unshift([category, t(category)])
  return `<div class="mc-tools">
    <label class="mc-search">${icon('search')}<input id="mc-search" type="search" maxlength="160"
      aria-label="${tr('Search mods or authors')}" placeholder="${tr('Search mods or authors')}"
      value="${esc(search)}" autocomplete="off" spellcheck="false"></label>
    ${selector('category', 'All categories', category, [['', t('All categories')], ...categories])}
    ${sources.length > 1 ? selector('source', 'All sources', source, [['', t('All sources')], ...sources.map((s) => [s.id, s.name] as [string, string])]) : ''}
    ${selector('sort', 'Filter', sort, [
      ['newest', t('Newest')],
      ['name', t('Name')],
    ])}
  </div>`
}

function image(item: Listing, number: 't' | number = 't') {
  const small = number === 't'
  // No network URLs from listings enter the webview. Only local IDs reach the image protocol.
  const src =
    supported(item) && (item.pictures > 0 || (small && item.pictureOnPage))
      ? convertFileSrc(item.key + '-' + number, 'market-img')
      : ''
  const publisher = item.tags.includes('Publisher image')
  return `<span class="mc-image${publisher ? ' mc-portrait' : ''}" aria-hidden="true">
    <span class="mc-monogram">${text([...item.title].slice(0, 1).join('').toUpperCase())}</span>
    ${src ? `<img src="${esc(src)}" alt="" ${small ? 'loading="lazy"' : ''} decoding="async" referrerpolicy="no-referrer">` : ''}
  </span>`
}

function badge(item: Listing) {
  const tags = item.tags
  const key = tags.includes('Mod tools')
    ? 'Mod tools'
    : tags.includes('VISE script')
      ? 'VISE script'
      : tags.includes('VISE plugin')
        ? 'VISE plugin'
        : tags.includes('Native')
          ? 'Native mod'
          : ''
  return key ? `<span class="mc-meta-badge">${tr(key)}</span>` : ''
}

function publisher(item: Listing) {
  const name = sourceOf(item)?.name || (isGitHub(item) ? 'GitHub' : '')
  return `<span class="mc-author" dir="auto">${[item.author, name].filter(Boolean).map(text).join(' · ')}</span>`
}

function installedProvider(name: string) {
  if (name === 'VISE Runner') return !!state.mods?.vise
  if (name === 'ViceHook') return !!state.mods?.mods.some((m) => m.name.toLowerCase() === 'vicehook.dll')
  return false
}

function dependency(item: Listing) {
  if (stateKey(item) !== featuredId || !item.requiredTool || !state.mods) return
  const [name, key] = item.requiredTool
  if (installedProvider(name) || (name === 'ViceHook' && state.mods.vise)) return
  return validKey(key) && key.startsWith(featuredId + '-') ? { name, key } : undefined
}

function managedElsewhere(item: Listing) {
  return (
    stateKey(item) === featuredId &&
    installedProvider(item.title) &&
    !receiptList.some((r) => r.key === item.key)
  )
}

function loaderConflict(item: Listing) {
  if (stateKey(item) !== featuredId) return false
  const other = item.title === 'ViceHook' ? 'VISE Runner' : item.title === 'VISE Runner' ? 'ViceHook' : ''
  return (
    !!other &&
    (installedProvider(other) ||
      receiptList.some((r) => r.key.startsWith(featuredId + '-') && r.title === other))
  )
}

function actionButton(item: Listing, busy: boolean) {
  const existing = receiptList.find((r) => r.key === item.key)
  const label = installLabel(existing, item.version)
  const key = item.key
  if (managedElsewhere(item)) return button('tab', 'Installed', { key: 'installed', glyph: 'check' })
  const inspect = label === 'View release' || !!dependency(item) || loaderConflict(item)
  return button(inspect ? 'detail' : label === 'Repair' ? 'repair' : 'review', inspect ? 'Details' : label, {
    id: 'mc-primary-' + key,
    key,
    style: existing || inspect ? '' : 'primary',
    disabled: !!pending || (!inspect && (busy || !state.config.paths.larpExe)),
    glyph: inspect ? 'info' : 'download',
    title: t(inspect ? 'Details' : label) + ' · ' + item.title,
  })
}

function gridItem(item: Listing, busy: boolean) {
  const own = receiptList.find((p) => p.key === item.key)
  const version = item.version || ''
  const id = 'mc-item-' + item.key
  return `<article class="mc-card" aria-labelledby="${id}-title">
    <button type="button" id="${id}" class="mc-cover" data-mc="detail" data-key="${item.key}"
      aria-label="${tr('Open details')} · ${text(item.title)}">
      ${image(item)}${own ? `<span class="mc-stamp">${icon('check')}${tr('Installed')}</span>` : ''}
    </button>
    <div class="mc-card-body">
      <div class="mc-identity">
        <button id="${id}-title" type="button" data-mc="detail" data-key="${item.key}"><bdi>${text(item.title)}</bdi></button>
        ${publisher(item)}
      </div>
      <p class="mc-summary" dir="auto">${text(item.summary || item.categories.map((k) => t(k)).join(' · ') || t('Open details'))}</p>
      <div class="mc-footer"><div class="mc-spec">${badge(item)}
        ${version ? `<bdi>${text(version)}</bdi>` : ''}</div>${actionButton(item, busy)}</div>
    </div>
  </article>`
}

function empty(title: string, body: string, action = '') {
  return `<div class="mc-blank">${icon('mods')}<h3>${tr(title)}</h3><p>${tr(body)}</p>${action}</div>`
}

function browse(data: Results, busy: boolean) {
  const available = data.mods.filter(supported)
  const more = data.sources.filter((s) => s.enabled && s.hasMore && (!source || s.id === source))
  return `${filters(data)}
    <div class="mc-range"><span role="status">${loading ? tr('Checking…') : tr('{0} mods', data.total)}</span>
      ${
        search || category || source
          ? button('reset', 'Reset filters', { style: 'ghost' })
          : `<div class="mc-actions">${button('tools', 'Mod tools', { style: 'ghost' })}
        ${button('tab', 'Search more sources', { key: 'sources', style: 'ghost' })}</div>`
      }</div>
    ${
      available.length
        ? `<div class="mc-grid">${available.map((m) => gridItem(m, busy)).join('')}</div>`
        : loading
          ? ''
          : empty(
              'No matching mods',
              'Try a different search or clear the filters.',
              button('reset', 'Reset filters'),
            )
    }
    <div class="mc-pager">
      ${
        data.hasMore
          ? button('more', 'Show more', { disabled: loading })
          : more
              .map((s) =>
                button('next', 'Load next page', {
                  key: s.id,
                  disabled: sourceBusy,
                  title: t('Load next page') + ' · ' + s.name,
                }),
              )
              .join('')
      }
    </div>`
}

function requirements(items: string[]) {
  if (!items.length) return ''
  return `<div class="mc-req"><strong>${tr('Requirements')}</strong>
    <ul>${items.map((r) => `<li dir="auto">${text(r)}</li>`).join('')}</ul></div>`
}

function details(item: Detail, busy: boolean) {
  const owner = receiptList.find((r) => r.key === item.key)
  const github = isGitHub(item)
  const files = item.files.filter((f) => canStage(f, github))
  const choices = files.map(
    (f) =>
      [f.id, [f.name, f.version, formatSize(f.sizeBytes ?? f.sizeHint)].filter(Boolean).join(' · ')] as [
        string,
        string,
      ],
  )
  const current = files.find((f) => f.id === selected)
  const needs = dependency(item)
  const external = managedElsewhere(item)
  const conflict = loaderConflict(item)
  const imageCount = Math.min(item.pictures, 24)
  const description = item.descriptionHtml || item.summary
  const reviewButton = files.length
    ? button('review', owner && owner.version === current?.version ? 'Repair' : 'Download and review', {
        key: item.key,
        id: 'mc-detail-review',
        file: current?.id,
        disabled: busy || !current || !state.config.paths.larpExe,
        style: 'primary',
        glyph: 'download',
      })
    : ''
  const actions =
    external || conflict
      ? button('tab', 'Installed', { key: 'installed', glyph: 'check' })
      : needs
        ? button('prerequisite', needs.name, {
            key: needs.key,
            style: 'primary',
            glyph: 'info',
            disabled: busy,
          })
        : files.length === 1
          ? reviewButton
          : ''
  return `<div class="mc-detail">
    ${button('back', 'Back to mods', { id: 'mc-back', style: 'ghost' })}
    <div class="mc-headline">
      <div class="mc-gallery">
        ${image(item, imageCount ? imageIndex : 't')}
        ${
          imageCount > 1
            ? `<div class="mc-strip">${Array.from(
                { length: imageCount },
                (_, i) =>
                  `<button type="button" data-mc="image" data-key="${i}" aria-pressed="${i === imageIndex}" aria-label="${tr('Open image')} ${i + 1}">${image(item, i)}</button>`,
              ).join('')}</div>`
            : ''
        }
      </div>
      <div class="mc-copy">
        <div class="mc-spec">${badge(item)}<span>${item.categories.map((c) => text(t(c))).join(' · ')}</span></div>
        <h2 dir="auto">${text(item.title)}</h2>
        ${publisher(item)}
        <div class="mc-spec"><bdi>${text(item.version)}</bdi><span>${text(item.updatedAt)}</span><span>${formatSize(item.fileSizeBytes)}</span></div>
        <div class="mc-actions">
          ${actions}
          ${item.pageUrl ? button('publisher', 'View publisher page', { style: 'ghost', key: item.key }) : ''}
        </div>
      </div>
    </div>
    ${conflict ? `<p class="mc-warning">${tr('A loader is already installed. Use only one at a time.')}</p>` : ''}
    ${
      description.length > 650
        ? `<details class="mc-notes"><summary dir="auto">${text(item.summary || description.slice(0, 210) + '…')}</summary><p dir="auto" class="mc-description">${text(description)}</p></details>`
        : description
          ? `<p dir="auto" class="mc-description">${text(description)}</p>`
          : ''
    }
    ${requirements(item.requirements)}
    <div class="mc-files">
      <div><strong>${tr('Available files')}</strong>${owner ? `<small>${tr('Installed')} · ${text(owner.version)}</small>` : ''}</div>
      ${
        files.length > 1
          ? selector('file', 'Choose a file', selected, [['', t('Choose a file')], ...choices])
          : files.length
            ? `<bdi>${text(choices[0]?.[1])}</bdi>`
            : `<span>${tr('No compatible release file')}</span>`
      }
      ${
        needs
          ? `<p class="mc-warning">${tr('Requires {0}', needs.name)}</p>`
          : external || files.length === 1
            ? ''
            : files.length
              ? reviewButton
              : `<span>${tr('This file needs a manual download from the publisher.')}</span>`
      }
    </div>
    ${item.history.length ? `<details class="mc-notes"><summary>${tr('Latest changes')}</summary>${item.history.map((c) => `<h4 dir="auto">${text(c.version)}</h4><p dir="auto">${text(c.notesHtml)}</p>`).join('')}</details>` : ''}
  </div>`
}

function installed(original: string, busy: boolean) {
  const packages = receiptList
    .map((r) => {
      const visible = result?.sources.some((s) => s.enabled && s.id === r.key.slice(0, 16))
      return `<div class="mc-row">
      <div><strong dir="auto">${text(r.title)}</strong><small dir="auto">${text([r.repo, r.version].filter(Boolean).join(' · '))}</small></div>
      <div class="mc-actions">
        ${visible ? button('detail', 'Details', { key: r.key }) + button('repair', 'Repair', { key: r.key, disabled: busy }) : ''}
        ${button('remove', 'Remove', { key: r.key, disabled: busy, style: 'ghost' })}
      </div></div>`
    })
    .join('')
  const library = `<section class="mc-sources mc-managed">
    <div class="mc-row"><h3>${tr('Installed from the catalog')}</h3>${button('tools', 'Mod tools', { style: 'ghost' })}</div>
    ${packages || `<p>${tr('No mods have been installed through the catalog yet.')}</p>`}
  </section>`
  return `${packages ? library : ''}${original}${packages ? '' : library}`
}

function sourceScreen(sources: Source[]) {
  const rows = sources
    .map((s) => {
      const bundled = s.id === featuredId
      return `<div class="mc-row">
      <div><strong dir="auto">${text(s.name)}</strong>
        <small>${bundled ? tr('Built-in selection') : text(s.url)} · ${tr('{0} mods', s.count)}</small>
        ${s.message ? `<small class="mc-warning">${text(s.message)}</small>` : ''}</div>
      <div class="mc-actions">
        ${s.enabled ? button('visit', 'Browse', { key: s.id, disabled: sourceBusy }) : ''}
        ${
          bundled
            ? ''
            : (s.enabled
                ? button('sync', 'Refresh', { key: s.id, glyph: 'refresh', disabled: sourceBusy })
                : '') +
              button('enable', s.enabled ? 'Turn off' : 'Turn on', { key: s.id, disabled: sourceBusy }) +
              button('forget', 'Remove', { key: s.id, disabled: sourceBusy, style: 'ghost' })
        }
      </div></div>`
    })
    .join('')
  return `<div class="mc-sources">
    <section>
      <h3>${tr('Add a source')}</h3>
      <p>${tr('Choose the sites VODKA can contact for listings, images and downloads.')}</p>
      <form id="mc-enter">
        <input id="mc-url" dir="ltr" autocomplete="off" spellcheck="false" type="text" maxlength="2048" required
          value="${esc(url)}" placeholder="${tr('GitHub repository or catalog URL')}" aria-label="${tr('GitHub repository or catalog URL')}">
        <button type="submit" class="btn sm primary"${sourceBusy ? ' disabled' : ''}>${tr('Add source')}</button>
      </form>
    </section>
    <section>
      <h3>${tr('Default sources')}</h3>
      <p>${tr('Adding a source does not install its mods.')}</p>
      <div class="mc-row">
        <div>${(defaults ?? []).map((d) => `<small dir="ltr">${text(d)}</small>`).join('')}</div>
        ${button('defaults', 'Add default sources', { disabled: sourceBusy || !defaults?.length })}
      </div>
    </section>
    <section><h3>${tr('Saved sources')}</h3>${rows}</section>
  </div>`
}

function operation() {
  if (!pending && !sourceBusy && !detailBusy) return ''
  const p = lastProgress
  const progress = p
    ? `<progress id="mc-bar" ${p.total ? `value="${p.bytes}" max="${p.total}"` : ''}></progress>`
    : ''
  return `<div class="mc-working" role="status"><span>${tr(phase || 'Checking…')}</span>
    ${progress}<bdi id="mc-dl-info">${[formatSize(p?.bytes), formatSize(p?.total)].filter(Boolean).join(' / ')}</bdi>
    ${pending && phase === 'Downloading…' ? button('cancel', 'Cancel', { id: 'mc-cancel' }) : ''}</div>`
}

export function renderMarket(installedHtml: string, busy: boolean): string {
  const inactive = state.mods?.noMods || state.config.launch.disableNativeMods
  const warning = state.config.paths.larpExe
    ? ''
    : tr('Select a VODKA core (vodka.exe) from a VODKA release first.')
  return `<div id="mod-market" class="mc-root">
    ${operation()}
    ${error ? `<div role="alert" class="mc-warning mc-row"><span>${text(error)}</span>${retryPage ? button('retry', 'Retry') : ''}</div>` : ''}
    ${receiptError && section === 'installed' ? `<div role="alert" class="mc-warning">${text(receiptError)}</div>` : ''}
    ${
      warning && section === 'browse'
        ? `<div class="mc-warning mc-row"><span>${warning}</span>
      <button type="button" class="btn sm" data-jump-settings="launcher" data-focus-path="larpExe">${icon('folder')}${tr('Folders')}</button></div>`
        : ''
    }
    ${inactive && section === 'browse' ? `<p class="mc-off">${tr('Mods are turned off. Installing a mod leaves them off.')}</p>` : ''}
    ${
      detail
        ? details(detail, busy)
        : section === 'installed'
          ? installed(installedHtml, busy)
          : section === 'sources'
            ? sourceScreen(result?.sources ?? [])
            : result
              ? browse(result, busy)
              : error
                ? ''
                : `<div class="mc-skeleton" role="status">${tr('Checking…')}</div>`
    }
  </div>`
}

export function previewBody(p: Preview): string {
  const count = p.files.length
  const info = p.verified ? tr('Verified against the published SHA-256 digest.') : tr('No publisher checksum')
  return `<div class="mc-review">
    <h3 dir="auto">${text(p.package.title)} <bdi>${text(p.package.version)}</bdi></h3>
    <p dir="auto">${text(p.package.repo || p.sourceName)} · <bdi dir="ltr">${text(p.host)}</bdi></p>
    <p dir="ltr">${text(p.fileName)} · ${formatSize(p.bytes)}</p>
    ${requirements(p.requirements)}
    <p class="mc-verify">${info}</p>
    <details><summary>${tr('Show checksum')}</summary><code dir="ltr">${text(p.sha256)}</code></details>
    <strong>${tr('Destination')} · ${count}</strong>
    <ul class="mc-dest">${p.files.map((n) => `<li><bdi dir="ltr">${text(n)}</bdi></li>`).join('')}</ul>
    ${p.replacing ? `<p>${tr('The installed version will be replaced.')}</p>` : ''}
    <p>${tr('Third-party code can run when you play. Install only mods you trust.')}</p>
  </div>`
}

// In-flight reads are bound to the query and runner that requested them.
async function loadCatalog(pageNumber = 1) {
  const serial = ++browseGeneration
  retryPage = undefined
  loading = true
  const query = {
    query: search.trim(),
    source: source || null,
    category: category || null,
    sort,
    page: pageNumber,
  }
  try {
    const data = await invoke<Results>('marketplace_browse', { query })
    if (serial !== browseGeneration) return
    result = data
    count = pageNumber
  } catch (e) {
    if (serial === browseGeneration) {
      error = String(e)
      retryPage = pageNumber
    }
  } finally {
    if (serial === browseGeneration) {
      loading = false
      draw()
    }
  }
}

export async function loadReceipts() {
  const serial = ++receiptGeneration
  const paths = protectedPath()
  try {
    const items = await invoke<Receipt[]>('marketplace_installed', { config: state.config })
    if (serial !== receiptGeneration || paths !== protectedPath()) return
    receiptList = items.filter((r) => validKey(r.key))
    receiptError = ''
  } catch (e) {
    if (serial !== receiptGeneration || paths !== protectedPath()) return
    receiptList = []
    receiptError = String(e)
  }
  draw()
}

function beforeSearch() {
  window.clearTimeout(searchTimer)
  ++browseGeneration
  error = ''
}
function resetSearch() {
  beforeSearch()
  search = category = source = ''
  sort = 'newest'
}
async function switchTo(tab: Section) {
  section = tab
  if (state.tab === 'Mods') state.subTab = marketTab()
  retryPage = undefined
  ++detailGeneration
  detail = undefined
  previousDetail = undefined
  detailBusy = false
  error = ''
  selected = ''
  draw()
  if (state.tab === 'Mods') atTop()
  if (tab === 'installed') await loadReceipts()
  if (tab === 'sources' && !defaults) {
    defaults = await invoke<string[]>('marketplace_defaults')
    draw()
  }
}

async function readDetails(key: string): Promise<Detail | undefined> {
  if (!validKey(key)) return
  const serial = ++detailGeneration
  detailBusy = true
  error = ''
  draw()
  try {
    const item = await invoke<Detail>('marketplace_mod_detail', { key, refresh: false })
    if (serial === detailGeneration && supported(item) && item.key === key && state.tab === 'Mods') {
      // Some listing pages only supply a description on the detail page.
      const card = result?.mods.find((m) => m.key === key)
      if (card && !card.summary && item.summary) card.summary = item.summary
      return item
    }
  } catch (e) {
    if (serial === detailGeneration && state.tab === 'Mods') throw e
  } finally {
    if (serial === detailGeneration) {
      detailBusy = false
      draw()
    }
  }
}

function showDetails(item: Detail) {
  if (!detail) {
    focus = document.activeElement?.id || 'mc-item-' + item.key
    lastY = document.getElementById('canvas')?.scrollTop || 0
  }
  selected = oneChoice(item.files, isGitHub(item))?.id ?? ''
  if (!selected) {
    const allowed = item.files.filter((f) => canStage(f, isGitHub(item)))
    if (allowed.length === 1) selected = allowed[0].id
  }
  detail = item
  imageIndex = 0
  draw()
  atTop()
  document.getElementById('mc-back')?.focus({ preventScroll: true })
}

function back() {
  if (previousDetail) {
    const saved = previousDetail
    previousDetail = undefined
    showDetails(saved)
    return
  }
  detail = undefined
  error = ''
  ++detailGeneration
  draw()
  document.getElementById('canvas')?.scrollTo(0, lastY)
  document.getElementById(focus)?.focus({ preventScroll: true })
}

async function changeSources(action: () => Promise<void>) {
  if (sourceBusy || pending) return
  sourceBusy = true
  error = ''
  draw()
  try {
    await action()
  } catch (e) {
    error = String(e)
  } finally {
    sourceBusy = false
    await loadCatalog()
  }
}

async function add() {
  const address = sourceAddress(url)
  if (!address) {
    error = t('Enter an HTTPS address or owner/repository.')
    draw()
    return
  }
  await changeSources(async () => {
    const added = await invoke<Source>('marketplace_add_source', { url: address, name: '', format: null })
    url = ''
    resetSearch()
    source = added.id
    say('Source added.')
    await switchTo('browse')
  })
}

async function presetSources() {
  await changeSources(async () => {
    const report = await invoke<{ added: Source[]; skipped: number; errors: string[] }>(
      'marketplace_add_default_sources',
    )
    say('Added {0} sources. Skipped {1}.', report.added.length, report.skipped)
    if (report.errors.length) error = report.errors.join(' · ')
    if (report.added.length) {
      resetSearch()
      if (!report.errors.length) await switchTo('browse')
      else error = report.errors.join(' · ')
    }
  })
}

function progress({ payload: p }: { payload: Progress }) {
  if (p.key !== pending) return
  lastProgress = p
  const bar = page()?.querySelector<HTMLProgressElement>('#mc-bar')
  if (!bar) {
    draw()
    return
  }
  if (p.total) {
    bar.max = p.total
    bar.value = p.bytes
  }
  const label = document.getElementById('mc-dl-info')
  if (label) label.textContent = [formatSize(p.bytes), formatSize(p.total)].filter(Boolean).join(' / ')
}

async function persisted() {
  if (state.pendingPaths?.size && (await Promise.all(state.pendingPaths)).includes(false))
    throw t('Save failed')
  await flushPendingWrites()
  if (state.saveError) throw t('Save failed')
  await saveConfig()
  return structuredClone(state.config)
}

async function review(owner: Owner, key: string, fileId?: string, repairOnly = false) {
  if (owner.blocked() || pending || sourceBusy || detailBusy || !validKey(key)) return
  const item = detail?.key === key ? detail : await readDetails(key)
  if (!item || owner.blocked() || pending) return
  const file = fileId ? item.files.find((f) => f.id === fileId) : oneChoice(item.files, isGitHub(item))
  const receipt = receiptList.find((r) => r.key === key)
  if (
    !file ||
    !canStage(file, isGitHub(item)) ||
    (repairOnly && (!receipt || (file.version || item.version) !== receipt.version)) ||
    dependency(item) ||
    managedElsewhere(item) ||
    loaderConflict(item)
  ) {
    showDetails(item)
    return
  }
  await owner.change(async () => {
    pending = key
    phase = 'Downloading…'
    cleared = false
    error = ''
    lastProgress = undefined
    draw()
    let stop: undefined | (() => void)
    let staged = false
    try {
      const config = await persisted()
      stop = await listen<Progress>('marketplace:progress', progress)
      if (cleared || state.tab !== 'Mods') return
      const p = await invoke<Preview>('marketplace_stage', { config, key, fileId: file.id })
      staged = true
      if (p.package.key !== key || cleared || state.tab !== 'Mods') return
      if (repairOnly && p.package.version !== receipt?.version) {
        showDetails(item)
        return
      }
      phase = 'Review installation'
      lastProgress = undefined
      draw()
      const action = p.replacing
        ? installLabel(
            receiptList.find((r) => r.key === key),
            p.package.version,
          )
        : 'Install'
      if (
        !(await confirmAction(
          t('Review installation'),
          previewBody(p),
          t(action === 'View release' ? 'Install' : action),
        ))
      )
        return
      if (
        !p.verified &&
        !(await confirmAction(
          t('No publisher checksum'),
          `<p>${tr('Third-party code can run when you play. Install only mods you trust.')}</p>
        <p dir="ltr">${text(p.host)}</p><code class="mc-digest" dir="ltr">${text(p.sha256)}</code>`,
          t('I trust this download without a publisher checksum.'),
        ))
      )
        return
      if (cleared || state.tab !== 'Mods') return
      phase = 'Installing…'
      draw()
      await invoke('marketplace_install', { config, token: p.token, trustUnverified: !p.verified })
      staged = false
      say(p.replacing ? 'Updated {0}.' : 'Installed {0}.', p.package.title)
      await loadReceipts()
      if (detail) back()
    } catch (e) {
      if (!cleared) throw e
    } finally {
      stop?.()
      if (staged) await invoke('marketplace_cancel', { key }).catch(() => {})
      pending = phase = ''
      lastProgress = undefined
      draw()
    }
  })
}

async function uninstall(owner: Owner, key: string) {
  const item = receiptList.find((p) => p.key === key)
  if (!item || owner.blocked()) return
  if (
    !(await confirmAction(
      t('Remove {0}?', item.title),
      `<p>${tr('Only files managed by VODKA will be removed.')}</p>`,
      t('Remove'),
    ))
  )
    return
  await owner.change(async () => {
    const config = await persisted()
    await invoke('marketplace_remove', { config, key, version: item.version })
    say('Removed {0}.', item.title)
    await loadReceipts()
  })
}

async function operate(btn: HTMLButtonElement, owner: Owner) {
  const action = btn.dataset.mc
  const key = btn.dataset.key || ''
  if (state.updateInstalling || btn.disabled || state.tab !== 'Mods') return
  if (action === 'cancel' && pending && phase === 'Downloading…') {
    cleared = true
    await invoke('marketplace_cancel', { key: pending })
    say('Download cancelled.')
    return
  }
  if (pending) return
  error = ''
  const failedPage = retryPage
  retryPage = undefined
  switch (action) {
    case 'tab':
      if (['installed', 'sources', 'browse'].includes(key)) await switchTo(key as Section)
      break
    case 'back':
      back()
      break
    case 'retry':
      if (failedPage) await loadCatalog(failedPage)
      break
    case 'reset':
      resetSearch()
      await loadCatalog()
      break
    case 'tools':
      resetSearch()
      category = 'Mod tools'
      source = featuredId
      await switchTo('browse')
      await loadCatalog()
      break
    case 'more':
      await loadCatalog(count + 1)
      break
    case 'prerequisite':
    case 'detail': {
      const d = await readDetails(key)
      if (d) {
        previousDetail = action === 'prerequisite' ? detail : undefined
        showDetails(d)
      }
      break
    }
    case 'image':
      imageIndex = Number(key)
      draw()
      break
    case 'publisher':
      await invoke('marketplace_open_page', { key })
      break
    case 'review':
    case 'repair':
      await review(owner, key, btn.dataset.file, action === 'repair')
      break
    case 'remove':
      await uninstall(owner, key)
      break
    case 'defaults':
      await presetSources()
      break
    case 'visit':
      resetSearch()
      source = key
      await switchTo('browse')
      await loadCatalog()
      break
    case 'sync':
    case 'next':
      await changeSources(async () => {
        const s = await invoke<Source>('marketplace_sync_source', { id: key, more: action === 'next' })
        if (s.message) error = s.message
      })
      break
    case 'enable':
    case 'forget': {
      const src = result?.sources.find((s) => s.id === key && s.id !== featuredId)
      if (!src) break
      if (
        action === 'forget' &&
        !(await confirmAction(
          t('Remove {0}?', src.name),
          tr('This keeps all installed mods.'),
          t('Remove source'),
        ))
      )
        break
      await changeSources(async () => {
        if (action === 'enable') await invoke('marketplace_enable_source', { id: key, enabled: !src.enabled })
        else {
          await invoke('marketplace_remove_source', { id: key })
          say('Source removed.')
        }
        if (source === key) resetSearch()
      })
      break
    }
  }
}

function failed(e: unknown) {
  error = String(e)
  draw()
}

// Only the current pane owns these handlers. A redraw replaces the whole pane.
export function mountMarket(owner: Owner) {
  const root = page()
  if (!root) return
  root.onclick = (e) => {
    const btn = (e.target as HTMLElement).closest<HTMLButtonElement>('button[data-mc]')
    if (!btn) return
    e.preventDefault()
    e.stopPropagation()
    void operate(btn, owner).catch(failed)
  }
  root.onchange = (e) => {
    const control = e.target as HTMLSelectElement
    if (control.id === 'mc-file') {
      selected = control.value
      draw()
      return
    }
    if (control.id === 'mc-source') {
      source = control.value
      category = ''
    } else if (control.id === 'mc-category') category = control.value
    else if (control.id === 'mc-sort') sort = control.value
    else return
    beforeSearch()
    void loadCatalog()
  }
  const enter = root.querySelector<HTMLFormElement>('#mc-enter')
  if (enter)
    enter.onsubmit = (e) => {
      e.preventDefault()
      void add().catch(failed)
    }
  const field = root.querySelector<HTMLInputElement>('#mc-url')
  if (field)
    field.oninput = () => {
      url = field.value
    }
  const input = root.querySelector<HTMLInputElement>('#mc-search')
  if (input)
    input.oninput = () => {
      search = input.value
      beforeSearch()
      searchTimer = window.setTimeout(() => void loadCatalog(), 165)
    }
  root.onkeydown = (e) => {
    if (e.key === 'Escape' && detail && !pending) {
      e.preventDefault()
      back()
    }
  }
  for (const img of root.querySelectorAll('img')) {
    const hide = () => {
      img.hidden = true
    }
    img.onerror = hide
    img.onload = () => {
      img.hidden = false
    }
    if (img.complete && img.naturalWidth === 0) hide()
  }
  const key = protectedPath()
  if (rootKey !== key) {
    rootKey = key
    receiptList = []
    receiptError = ''
    ++detailGeneration
    detailBusy = false
    detail = undefined
    previousDetail = undefined
    void loadReceipts()
  }
  if (!initial) {
    initial = true
    void loadCatalog()
  }
}
