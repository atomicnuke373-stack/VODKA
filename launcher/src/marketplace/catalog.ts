import { convertFileSrc, invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { icons } from '../controls'
import { t } from '../i18n'
import { esc, navigationIndex } from '../ui'
import { state } from '../state'
import { views } from '../views'
import { setNotice } from '../feedback'
import { confirmAction } from '../confirm'
import { flushPendingWrites } from '../flush'
import { saveConfig } from '../persistence'
import {
  canStage,
  favoriteLimit,
  featuredId,
  formatSize,
  installLabel,
  marketTabs,
  modFavorites,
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
type Owner = { change: ModAction; blocked(): boolean; refreshInventory(): Promise<void> }
type DetailRead = { key: string; paths: string; response: Promise<Detail> }
type SavedDetail = { item: Detail; file: string; image: number }
const tr = (label: string, ...args: (string | number)[]) => esc(t(label, ...args))
const localCopy = {
  pathsChanged: 'Launcher folders changed. Review the mod again before installing.',
  favorite: 'Favorite',
  add: 'Add to favorites',
  remove: 'Remove from favorites',
  favoritesFirst: 'Favorites first',
  installedFirst: 'Installed first',
  full: 'You can keep up to {0} favorites. Remove a favorite to add another.',
  session: 'Favorites are available for this session only.',
}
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
// Match the native marketplace's full path check, including a changed game folder.
const protectedPath = (paths = state.config.paths) => JSON.stringify(paths)
const stateKey = (item: Listing) => item.key.slice(0, 16)
const sourceOf = (item: Listing) => result?.sources.find((s) => s.id === stateKey(item))
const isGitHub = (item: Listing) => stateKey(item) === featuredId || sourceOf(item)?.format === 'github'
const supported = (item: Listing) => !item.adult && validKey(item.key)
const icon = (
  key: 'mods' | 'search' | 'settings' | 'refresh' | 'download' | 'info' | 'close' | 'check' | 'folder',
) => `<span class="mc-icon" aria-hidden="true">${icons[key]}</span>`

let section: Section = 'browse'
const favorites = modFavorites()
let shownFirst: string[] | undefined
let result: Results | undefined
let receiptList: Receipt[] = []
let receiptPaths = ''
let receiptError = ''
let detail: Detail | undefined
let previousDetail: SavedDetail | undefined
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
let refreshInventory = false
let refreshReceipts = false
let initial = false
let browseGeneration = 0
let receiptGeneration = 0
let reading: DetailRead | undefined
let focus = ''
let lastY = 0
let imageIndex = 0
let cleared = false

function inventoryReady() {
  return !!state.mods && !state.pendingPaths?.size && receiptPaths === protectedPath()
}

// The shell renders before it mounts. Drop the old installation before any
// receipt, dependency, loader or stored selection can reach that first frame.
function syncInstallation() {
  const key = protectedPath()
  if (rootKey === key) return
  if (rootKey) {
    state.mods = undefined
    refreshInventory = true
  }
  rootKey = key
  refreshReceipts = true
  ++receiptGeneration
  receiptList = []
  receiptPaths = receiptError = selected = ''
  reading = detail = previousDetail = undefined
}

export function leaveMarket() {
  // Keep the user's catalog and selected subtab. On re-entry the shell starts
  // a new inventory read, and mountMarket checks receipts for that visit.
  rootKey = ''
  refreshInventory = false
  ++receiptGeneration
  receiptPaths = ''
  reading = undefined
  if (pending) cleared = true
  if (loading) {
    window.clearTimeout(searchTimer)
    ++browseGeneration
    initial = loading = false
  }
}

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
      ['favorites', t(localCopy.favoritesFirst)],
      ['installed', t(localCopy.installedFirst)],
    ])}
  </div>`
}

function image(item: Listing, number: 't' | number = 't', lazy = number === 't') {
  // No network URLs from listings enter the webview. Only local IDs reach the image protocol.
  const src =
    supported(item) && (item.pictures > 0 || (number === 't' && item.pictureOnPage))
      ? convertFileSrc(item.key + '-' + number, 'market-img')
      : ''
  const publisher = item.tags.includes('Publisher image')
  return `<span class="mc-image${publisher ? ' mc-portrait' : ''}" aria-hidden="true">
    <span class="mc-monogram">${text([...item.title].slice(0, 1).join('').toUpperCase())}</span>
    ${src ? `<img src="${esc(src)}" alt="" ${lazy ? 'loading="lazy"' : ''} decoding="async" referrerpolicy="no-referrer">` : ''}
  </span>`
}

const gallerySize = (item: Detail) => Math.min(item.pictures, 24)

function selectImage(index: number, moveFocus = false) {
  if (!detail || !supported(detail) || !Number.isInteger(index) || index < 0 || index >= gallerySize(detail)) return
  const root = page()
  const hero = root?.querySelector<HTMLImageElement>('.mc-gallery > .mc-image img')
  const strip = root?.querySelectorAll<HTMLButtonElement>('.mc-strip button')
  if (!hero || !strip?.[index]) return
  if (index !== imageIndex) {
    strip[imageIndex]?.setAttribute('aria-pressed', 'false')
    strip[index].setAttribute('aria-pressed', 'true')
    imageIndex = index
    hero.hidden = false
    hero.src = convertFileSrc(detail.key + '-' + index, 'market-img')
  }
  if (moveFocus) strip[index].focus()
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

function favoriteButton(item: Listing) {
  const saved = favorites.has(item.key)
  return `<button type="button" class="mc-favorite" id="mc-favorite-${item.key}" data-mc="favorite"
    data-key="${item.key}" aria-pressed="${saved}" aria-label="${tr(localCopy.favorite)} · ${text(item.title)}"
    title="${tr(saved ? localCopy.remove : localCopy.add)}"${pending ? ' disabled' : ''}>
    <svg viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linejoin="round">
      <path d="M12 2.5l2.95 6.05 6.65.95-4.8 4.7 1.13 6.6L12 17.68 6.07 20.8 7.2 14.2 2.4 9.5l6.65-.95z"/>
    </svg>
  </button>`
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
      <div class="mc-card-head">
        <div class="mc-identity">
          <button id="${id}-title" type="button" data-mc="detail" data-key="${item.key}"><bdi>${text(item.title)}</bdi></button>
          ${publisher(item)}
        </div>
        ${favoriteButton(item)}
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
  const imageCount = gallerySize(item)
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
                  `<button type="button" data-mc="image" data-key="${i}" aria-pressed="${i === imageIndex}" aria-label="${tr('Open image')} ${i + 1}">${image(item, i, true)}</button>`,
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
          ${favoriteButton(item)}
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
          : external || conflict || files.length === 1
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
        ${visible ? button('detail', 'Details', { key: r.key, id: 'mc-receipt-' + r.key }) + button('repair', 'Repair', { key: r.key, disabled: busy }) : ''}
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
  if (!pending && !sourceBusy)
    return `<div id="mc-reading" role="status"${reading ? '' : ' hidden'}><span class="mc-working">${tr('Checking…')}</span></div>`
  const p = lastProgress
  const progress = p
    ? `<progress id="mc-bar" ${p.total ? `value="${p.bytes}" max="${p.total}"` : ''}></progress>`
    : ''
  return `<div class="mc-working" role="status"><span>${tr(phase || 'Checking…')}</span>
    ${progress}<bdi id="mc-dl-info">${[formatSize(p?.bytes), formatSize(p?.total)].filter(Boolean).join(' / ')}</bdi>
    ${pending && phase === 'Downloading…' ? button('cancel', 'Cancel', { id: 'mc-cancel' }) : ''}</div>`
}

export function renderMarket(renderInstalled: () => string, busy: boolean): string {
  syncInstallation()
  const locked = busy || !inventoryReady()
  const inactive = state.mods?.noMods || state.config.launch.disableNativeMods
  const warning = state.config.paths.larpExe
    ? ''
    : tr('Select a VODKA core (vodka.exe) from a VODKA release first.')
  return `<div id="mod-market" class="mc-root">
    ${operation()}
    ${error ? `<div role="alert" class="mc-warning mc-row"><span>${text(error)}</span>${retryPage ? button('retry', 'Retry') : ''}</div>` : ''}
    ${receiptError && section !== 'sources' ? `<div role="alert" class="mc-warning mc-row">${text(receiptError)}${button('receipts', 'Retry')}</div>` : ''}
    ${
      warning && section === 'browse'
        ? `<div class="mc-warning mc-row"><span>${warning}</span>
      <button type="button" class="btn sm" data-jump-settings="launcher" data-focus-path="larpExe">${icon('folder')}${tr('Folders')}</button></div>`
        : ''
    }
    ${inactive && section === 'browse' ? `<p class="mc-off">${tr('Mods are turned off. Installing a mod leaves them off.')}</p>` : ''}
    ${
      detail
        ? details(detail, locked)
        : section === 'installed'
          ? installed(renderInstalled(), locked)
          : section === 'sources'
            ? sourceScreen(result?.sources ?? [])
            : result
              ? browse(result, locked)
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

function firstKeys() {
  if (sort === 'favorites') return favorites.list()
  if (sort === 'installed') return [...new Set(receiptList.map((r) => r.key))]
}

function currentOrder(first: string[] | undefined) {
  const now = firstKeys()
  return first?.length === now?.length && !first?.some((key, index) => key !== now?.[index])
}

// Sort across the entire local catalog, before the backend truncates to a page.
async function loadCatalog(pageNumber = 1, orderOnly = false): Promise<void> {
  const serial = ++browseGeneration
  retryPage = undefined
  loading = true
  const first = firstKeys()
  const query = {
    query: search.trim(),
    source: source || null,
    category: category || null,
    ...(first ? { sort: 'first', first } : { sort }),
    page: pageNumber,
  }
  try {
    const data = await invoke<Results>('marketplace_browse', { query })
    if (serial !== browseGeneration) return
    // A star or an install may have changed while this page was loading.
    if (!currentOrder(first)) return loadCatalog(pageNumber, true)
    shownFirst = first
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
      if (!orderOnly || retryPage || (!detail && section === 'browse')) {
        const focused = document.activeElement?.id
        draw()
        if (orderOnly && focused?.startsWith('mc-favorite-')) {
          // An unstarred item may have moved beyond the loaded pages.
          const target = document.getElementById(focused)
            ?? page()?.querySelector<HTMLButtonElement>('.mc-card .mc-favorite')
          target?.focus()
        }
      }
    }
  }
}

export async function loadReceipts() {
  const serial = ++receiptGeneration
  const paths = protectedPath()
  // Old rows may still be visible while a new installation is being checked.
  receiptPaths = ''
  try {
    const items = await invoke<Receipt[]>('marketplace_installed', { config: state.config })
    if (serial !== receiptGeneration || paths !== protectedPath()) return
    receiptList = items.filter((r) => validKey(r.key))
    receiptPaths = paths
    receiptError = ''
  } catch (e) {
    if (serial !== receiptGeneration || paths !== protectedPath()) return
    receiptList = []
    receiptError = String(e)
  }
  if (sort === 'installed' && !loading && !currentOrder(shownFirst)) return loadCatalog(count)
  draw()
}

function beforeSearch() {
  window.clearTimeout(searchTimer)
  ++browseGeneration
  setReading(undefined)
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
  setReading(undefined)
  detail = undefined
  previousDetail = undefined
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

function setReading(request: DetailRead | undefined) {
  reading = request
  // Keep the grid, focused button, loaded images and scroll position until a detail is ready.
  const status = page()?.querySelector<HTMLElement>('#mc-reading')
  if (status) status.hidden = !request
}

async function readDetails(key: string): Promise<Detail | undefined> {
  if (!validKey(key) || sourceBusy) return
  const paths = protectedPath()
  // Reuse the in-flight response, never the intent. A later Details click must
  // supersede an Install click for the same entry without starting a download.
  const response = reading?.key === key && reading.paths === paths
    ? reading.response
    : invoke<Detail>('marketplace_mod_detail', { key, refresh: false })
  const request = { key, paths, response }
  const current = () => reading === request && state.tab === 'Mods' && paths === protectedPath()
  setReading(request)
  try {
    const item = await response
    if (current() && supported(item) && item.key === key) {
      // Some listing pages only supply a description on the detail page.
      const card = result?.mods.find((m) => m.key === key)
      if (card && !card.summary && item.summary) card.summary = item.summary
      return item
    }
  } catch (e) {
    if (current()) throw e
  } finally {
    if (reading === request) setReading(undefined)
  }
}

function showDetails(item: Detail, saved?: SavedDetail) {
  if (!detail) {
    focus = document.activeElement?.id || (section === 'installed' ? 'mc-receipt-' : 'mc-item-') + item.key
    lastY = document.getElementById('canvas')?.scrollTop || 0
  }
  selected = oneChoice(item.files, isGitHub(item))?.id ?? ''
  if (!selected) {
    const allowed = item.files.filter((f) => canStage(f, isGitHub(item)))
    if (allowed.length === 1) selected = allowed[0].id
  }
  detail = item
  if (saved) selected = saved.file
  imageIndex = saved?.image ?? 0
  draw()
  atTop()
  document.getElementById('mc-back')?.focus({ preventScroll: true })
}

function back() {
  setReading(undefined)
  if (previousDetail) {
    const saved = previousDetail
    previousDetail = undefined
    showDetails(saved.item, saved)
    return
  }
  detail = undefined
  error = ''
  draw()
  document.getElementById('canvas')?.scrollTo(0, lastY)
  document.getElementById(focus)?.focus({ preventScroll: true })
}

async function changeSources(action: () => Promise<void>) {
  if (sourceBusy || pending) return
  setReading(undefined)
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
  if (owner.blocked() || pending || sourceBusy || !inventoryReady() || !validKey(key)) return
  const paths = protectedPath()
  if (detail?.key === key) setReading(undefined)
  const item = detail?.key === key ? detail : await readDetails(key)
  if (!item || owner.blocked() || pending || !inventoryReady() || paths !== protectedPath()) return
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
    // A review only authorizes the folders in use at the original click.
    const stopped = (snapshot = paths) => {
      if (cleared || state.tab !== 'Mods') return true
      if (inventoryReady() && snapshot === paths && paths === protectedPath()) return false
      error = t(localCopy.pathsChanged)
      return true
    }
    try {
      const config = await persisted()
      if (stopped(protectedPath(config.paths))) return
      stop = await listen<Progress>('marketplace:progress', progress)
      if (stopped()) return
      const p = await invoke<Preview>('marketplace_stage', { config, key, fileId: file.id })
      staged = true
      if (p.package.key !== key || stopped()) return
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
      if (stopped()) return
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
      phase = 'Installing…'
      draw()
      if (stopped()) return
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
  const { version } = item
  const paths = receiptPaths
  const serial = receiptGeneration
  // The same key and version can exist in multiple installations. Neither a
  // pending path edit nor a refreshed receipt may inherit this confirmation.
  const current = (snapshot = paths) => {
    if (state.tab !== 'Mods' || section !== 'installed' || detail || pending || state.updateInstalling) return false
    if (
      paths && !state.pendingPaths?.size && snapshot === paths && paths === protectedPath() &&
      serial === receiptGeneration && receiptList.find((p) => p.key === key) === item && item.version === version
    ) return true
    say('Something changed since the preview, so nothing was changed. Review it again.')
    return false
  }
  if (!current()) return
  if (
    !(await confirmAction(
      t('Remove {0}?', item.title),
      `<p>${tr('Only files managed by VODKA will be removed.')}</p>`,
      t('Remove'),
    ))
  )
    return
  if (owner.blocked() || !current()) return
  await owner.change(async () => {
    if (!current()) return
    const config = await persisted()
    if (!current(protectedPath(config.paths))) return
    await invoke('marketplace_remove', { config, key, version })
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
  if (action === 'favorite') {
    const item = detail ?? result?.mods.find((entry) => entry.key === key)
    if (!item || item.key !== key || !supported(item)) return
    const status = favorites.toggle(key)
    if (status === 'full') return say(localCopy.full, favoriteLimit)
    if (status === 'session') say(localCopy.session)
    const saved = favorites.has(key)
    btn.setAttribute('aria-pressed', String(saved))
    btn.title = t(saved ? localCopy.remove : localCopy.add)
    if (sort === 'favorites' && !loading) await loadCatalog(count, true)
    return
  }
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
    case 'receipts':
      await loadReceipts()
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
      if (loading || !result?.hasMore) break
      btn.disabled = true
      await loadCatalog(count + 1)
      break
    case 'prerequisite':
    case 'detail': {
      const d = await readDetails(key)
      if (d) {
        previousDetail = action === 'prerequisite' && detail
          ? { item: detail, file: selected, image: imageIndex }
          : undefined
        showDetails(d)
      }
      break
    }
    case 'image':
      selectImage(Number(key))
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
      loading = true
      searchTimer = window.setTimeout(() => void loadCatalog(), 165)
    }
  root.onkeydown = (e) => {
    if (e.key === 'Escape' && (reading || detail) && !pending) {
      e.preventDefault()
      if (reading) setReading(undefined)
      else back()
      return
    }
    if (!detail || pending || state.updateInstalling) return
    if (e.altKey || e.ctrlKey || e.metaKey || e.shiftKey || e.isComposing) return
    const button = (e.target as HTMLElement).closest<HTMLButtonElement>('button[data-mc="image"]')
    if (!button) return
    const rtl = document.documentElement.dir === 'rtl'
    const next = navigationIndex(e.key, Number(button.dataset.key), gallerySize(detail), rtl)
    if (next !== null) {
      e.preventDefault()
      selectImage(next, true)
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
  syncInstallation()
  if (refreshInventory) {
    refreshInventory = false
    void owner.refreshInventory()
  }
  if (refreshReceipts) {
    refreshReceipts = false
    void loadReceipts()
  }
  if (!initial) {
    initial = true
    void loadCatalog()
  }
}
