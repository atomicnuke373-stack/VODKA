import assert from 'node:assert/strict'
import { registerHooks } from 'node:module'
import { setImmediate as settle } from 'node:timers/promises'
import test from 'node:test'
import { LAUNCHER_LANGUAGES, setLanguage, t } from '../src/i18n.ts'
import {
  canStage, favoriteLimit, featuredId, formatSize, installLabel, modFavorites, oneChoice, sourceAddress, validKey,
} from '../src/marketplace/model.ts'

const digest = 'a'.repeat(64)
const key = featuredId + '-00112233445566aa'
const file = {
  id: 'asset', name: 'mod.zip', sizeBytes: 200, sha256: digest, latest: true, version: 'v1.2',
  delivery: { kind: 'direct', url: 'https://example.org/mod.zip' },
}
const receipt = { key, title: 'Example', version: 'v1.2' }

test('mod sources accept a repository or a public HTTPS URL without credentials', () => {
  assert.equal(sourceAddress(' dev/project.name '), 'https://github.com/dev/project.name')
  assert.equal(sourceAddress('https://EXAMPLE.org/Cat?q=One#ref'), 'https://example.org/Cat?q=One')
  for (const s of [
    '', 'bad repo/mod', '../mod', 'dev/..', 'dev/.', 'https://example.org/a b',
    'https://alice:secret@example.org/', 'http://example.org/', 'file:///C:/unwanted',
    'https://localhost./', 'https://www.localhost/', 'https://127.1/', 'https://192.168.1.1/',
    'https://[::1]/', 'https://example.org\\not-a-path',
  ]) assert.equal(sourceAddress(s), null, s)
  assert.ok(validKey(key))
  for (const bad of ['../', key + '/a.zip', key.toUpperCase(), key.slice(1)]) assert.ok(!validKey(bad))
})

test('automatic selection needs one compatible current file and a digest for GitHub', () => {
  const noDigest = { ...file, sha256: null }
  assert.ok(canStage(file, true))
  assert.ok(!canStage(noDigest, true))
  assert.ok(canStage(noDigest, false))
  for (const change of [
    { name: 'setup.exe' }, { name: '../x.dll' }, { name: 'y.7z' }, { name: 'bad:stream.asi' },
    { sha256: digest.slice(1) }, { sizeBytes: 0 }, { sizeBytes: 256 * 1024 * 1024 + 1 },
    { delivery: { kind: 'page', url: file.delivery.url } },
    { delivery: { kind: 'direct', url: 'http://example.org/unsafe.zip' } },
  ]) assert.equal(canStage({ ...file, ...change }), false, JSON.stringify(change))
  assert.equal(oneChoice([file, { ...file, latest: false }], true), file)
  assert.equal(oneChoice([file, { ...file, id: 'variant' }], true), undefined)
  assert.equal(oneChoice([noDigest], true), undefined)
  assert.equal(formatSize(2 ** 20), '1.0 MiB')
})

test('versions distinguish updates from repair and require a review for downgrades', () => {
  assert.equal(installLabel(undefined, 'v1.0'), 'Install')
  assert.equal(installLabel(receipt, 'v1.10'), 'Update')
  assert.equal(installLabel(receipt, '1.2.0'), 'Repair')
  for (const version of ['1.1.99', 'nightly', 'v1.3-rc1', null]) {
    assert.equal(installLabel(receipt, version), 'View release')
  }
})

// Exercise the real tab, render, and consent flow with an inert IPC boundary.
// No user configuration, network traffic, WebView or filesystem writes.
const root = { querySelector: () => null, querySelectorAll: () => [] }
globalThis.document = { documentElement: {}, activeElement: null, querySelector: () => root, getElementById: () => null }
globalThis.HTMLInputElement = class {}
const storage = new Map()
globalThis.window = {
  setTimeout, clearTimeout,
  localStorage: { getItem: id => storage.get(id) ?? null, setItem: (id, data) => storage.set(id, data) },
}
const state = {
  tab: 'Mods', subTab: 'Browse mods', mods: { mods: [] },
  config: { paths: { larpExe: 'test/vodka.exe', modsDir: '' }, launch: { disableNativeMods: true } },
}
const listing = {
  ...receipt, author: 'A<script>', summary: 'Example & preview', tags: ['Native'], categories: [],
  pictures: 1, descriptionHtml: 'Description', requirements: ['A <loader>'], files: [file], history: [],
}
const preview = {
  package: receipt, verified: true, sha256: digest, bytes: 200, host: 'cdn.example.org',
  fileName: file.name, token: 'one-time', requirements: listing.requirements, files: ['mods/example.asi'],
}
let html = ''
let receipts = []
let paneRenders = 0
let detailReply
let browseReply
let saveReply
let receiptReply
const calls = []
const prompts = []
const answers = []
globalThis.modTest = {
  state,
  views: { renderPane() {
    paneRenders++
    html = renderMarket(() => '<div id="original-mod-switches"></div>', false)
  } },
  setNotice() {}, flushPendingWrites() {}, saveConfig: () => saveReply?.promise, listen: () => () => {},
  convertFileSrc: (id, scheme) => 'http://' + scheme + '.localhost/' + id,
  confirmAction(...args) { prompts.push(args); return answers.shift() },
  async invoke(command, args) {
    calls.push({ command, args })
    switch (command) {
      case 'marketplace_installed': return receiptReply?.promise ?? receipts
      case 'marketplace_browse': return browseReply?.promise ?? {
        mods: [listing, { ...listing, title: 'Filtered', adult: true }], total: 1,
        sources: [{ id: featuredId, enabled: true, name: 'GitHub' }], categories: [], hasMore: true,
      }
      case 'marketplace_mod_detail': return detailReply?.promise ?? { ...listing, key: args.key }
      case 'marketplace_stage': return { ...preview, package: { ...receipt, key: args.key } }
      case 'marketplace_cancel': return
      case 'marketplace_install': receipts = [receipt]; return
      case 'marketplace_remove': receipts = []; return
      case 'marketplace_defaults': return ['https://example.org']
      default: throw new Error(command)
    }
  },
}

const fixture = 'export const { invoke, convertFileSrc, listen, state, views, setNotice, confirmAction, ' +
  'flushPendingWrites, saveConfig } = globalThis.modTest'
const mocks = new Set(['@tauri-apps/api/core', '@tauri-apps/api/event', '../state', '../views',
  '../feedback', '../confirm', '../flush', '../persistence'])
registerHooks({
  resolve(specifier, context, next) {
    if (mocks.has(specifier)) return { shortCircuit: true, url: 'data:text/javascript,' + encodeURIComponent(fixture) }
    return next(/^(\.\/locales\/|\.\.?\/(controls|ui|i18n|model)$)/.test(specifier) ? specifier + '.ts' : specifier, context)
  },
})
const { mountMarket, renderMarket, previewBody, selectMarketTab, loadReceipts, leaveMarket } =
  await import('../src/marketplace/catalog.ts')
const click = async (mc, target = key) => {
  const button = { dataset: { mc, key: target }, setAttribute(name, value) { this[name] = value } }
  root.onclick({
    target: { closest: () => button },
    preventDefault() {}, stopPropagation() {},
  })
  await settle()
  return button
}
const choose = async (filter, value) => {
  root.onchange({ target: { id: 'mc-' + filter, value } })
  await settle()
}
const lastQuery = () => calls.findLast(c => c.command === 'marketplace_browse').args.query
const count = command => calls.filter(c => c.command === command).length
const owner = {
  change: action => action(), blocked: () => false,
  refreshInventory: async () => { state.mods = { mods: [] } },
}
async function startBrowse() {
  selectMarketTab('Browse mods')
  mountMarket(owner)
  await settle()
}

async function startInstalled(t) {
  const paths = state.config.paths
  receipts = [{ ...receipt }]
  mountMarket(owner)
  selectMarketTab('Installed')
  await settle()
  t.after(async () => {
    state.config.paths = paths
    delete state.pendingPaths
    saveReply = undefined
    receiptReply = undefined
    answers.length = 0
    receipts = []
    await startBrowse()
    await loadReceipts()
  })
  return count('marketplace_remove')
}

test('new catalog strings work in the launcher languages and untrusted markup stays text', async () => {
  for (const [locale] of LAUNCHER_LANGUAGES) {
    if (locale === 'auto') continue
    await setLanguage(locale, null)
    const body = previewBody({
      ...preview, fileName: 'x<img>.zip', files: ['mods/\u202e<script>.dll'], package: { ...receipt, title: '<svg>' },
    })
    assert.ok(body.includes(t('Destination')), locale)
    assert.ok(body.includes('&lt;loader&gt;'), locale)
    assert.ok(body.includes('&lt;script&gt;'), locale)
    assert.doesNotMatch(body, /<svg>|<img>|<script>|\u202e/)
    assert.ok(body.includes(digest))
  }
  await setLanguage('en', null)
})

test('the launcher preserves its installed switches, disabled state and explicit install consent', async () => {
  mountMarket(owner)
  await settle()
  assert.match(html, /Mods are turned off/)
  assert.match(html, /A&lt;script&gt;/)
  assert.match(html, /market-img\.localhost/)
  assert.doesNotMatch(html, /Filtered|<script>/)
  assert.equal(count('marketplace_defaults'), 0)
  answers.push(false)
  await click('review')
  assert.match(prompts.at(-1)[1], /cdn\.example\.org/)
  assert.match(prompts.at(-1)[1], /mods\/example\.asi/)
  assert.equal(count('marketplace_cancel'), 1)
  assert.equal(count('marketplace_install'), 0)
  answers.push(true)
  await click('review')
  assert.deepEqual(calls.find(c => c.command === 'marketplace_install').args, {
    config: state.config, token: preview.token, trustUnverified: false,
  })
  assert.equal(state.config.launch.disableNativeMods, true)
  selectMarketTab('Installed')
  await settle()
  assert.match(html, /original-mod-switches/)
  assert.match(html, /data-mc="repair"/)
  const stages = count('marketplace_stage')
  receipts = [{ ...receipt, version: 'v1.0' }]
  await loadReceipts()
  await click('repair')
  assert.match(html, /mc-detail/)
  assert.equal(count('marketplace_stage'), stages)
  await click('back')
  answers.push(true)
  await click('remove')
  assert.equal(count('marketplace_remove'), 1)
  assert.match(html, /original-mod-switches/)
  selectMarketTab('Sources')
  await settle()
  assert.equal(count('marketplace_defaults'), 1)
  assert.equal(count('marketplace_add_default_sources'), 0)
  selectMarketTab('Browse mods')
  await settle()
})

test('absent core links to Folders, a missing dependency opens details, and competing loaders cannot install', async () => {
  state.config.paths.larpExe = ''
  mountMarket(owner)
  await settle()
  assert.match(html, /data-focus-path="larpExe"/)
  assert.match(html, /data-mc="review"[^>]*disabled/)
  state.config.paths.larpExe = 'test/vodka.exe'
  listing.requiredTool = ['VISE Runner', featuredId + '-1122334455667788']
  mountMarket(owner)
  await settle()
  await click('review')
  assert.match(html, /data-mc="prerequisite"/)
  assert.doesNotMatch(html, /id="mc-detail-review"/)
  await click('back')
  delete listing.requiredTool
  state.mods.vise = { enabled: false }
  listing.title = 'ViceHook'
  const before = count('marketplace_stage')
  await click('review')
  assert.match(html, /A loader is already installed/)
  assert.doesNotMatch(html, /id="mc-detail-review"/)
  assert.equal(count('marketplace_stage'), before)
  await click('back')
  listing.title = receipt.title
  state.mods.vise = null
})

test('the hidden Installed pane is not constructed when browsing or reading details', async () => {
  await startBrowse()
  let rows = 0
  const switches = () => { rows++; return '<div id="many-mod-rows"></div>' }
  assert.doesNotMatch(renderMarket(switches, false), /many-mod-rows/)
  assert.equal(rows, 0)
  selectMarketTab('Installed')
  await settle()
  assert.match(renderMarket(switches, false), /id="many-mod-rows"/)
  assert.equal(rows, 1)
  await click('detail')
  assert.doesNotMatch(renderMarket(switches, false), /many-mod-rows/)
  assert.equal(rows, 1)
  selectMarketTab('Browse mods')
  await settle()
})

test('rapid clicks share one detail read and only the last intent can act on it', async t => {
  await startBrowse()
  const status = { hidden: true }
  t.mock.method(root, 'querySelector', selector => selector === '#mc-reading' ? status : null)
  const reads = count('marketplace_mod_detail')
  const stages = count('marketplace_stage')
  const before = paneRenders
  detailReply = Promise.withResolvers()
  await click('review')
  await click('detail')
  await click('detail')
  assert.equal(status.hidden, false)
  detailReply.resolve({ ...listing })
  detailReply = undefined
  await settle()
  assert.equal(count('marketplace_mod_detail') - reads, 1)
  assert.equal(status.hidden, true)
  assert.equal(count('marketplace_stage'), stages, 'a replaced install intent may not stage files')
  assert.equal(paneRenders - before, 1, 'no full grid rebuild while the read is pending')
  assert.match(html, /class="mc-detail"/)
  await click('back')
})

test('the latest Install replaces the prior detail read for the same or a different key', async () => {
  await startBrowse()
  for (const next of [key, featuredId + '-aabbccdd00112233']) {
    const reads = count('marketplace_mod_detail')
    const stages = count('marketplace_stage')
    const first = detailReply = Promise.withResolvers()
    await click(next === key ? 'detail' : 'review')
    if (next !== key) detailReply = Promise.withResolvers()
    await click('review', next)
    assert.equal(count('marketplace_mod_detail'), reads + (next === key ? 1 : 2))
    if (next !== key) {
      first.resolve({ ...listing })
      await settle()
      assert.equal(count('marketplace_stage'), stages)
    }
    answers.push(false)
    detailReply.resolve({ ...listing, key: next })
    detailReply = undefined
    await settle()
    assert.equal(count('marketplace_stage'), stages + 1)
    assert.equal(calls.findLast(c => c.command === 'marketplace_stage').args.key, next)
    assert.doesNotMatch(html, /class="mc-detail"/)
  }
})

test('leaving Mods and returning cannot revive a pending detail or install request', async () => {
  await startBrowse()
  const stages = count('marketplace_stage')
  for (const action of ['detail', 'review']) {
    detailReply = Promise.withResolvers()
    await click(action)
    leaveMarket()
    state.tab = 'Saves'
    await settle()
    state.tab = 'Mods'
    state.mods = undefined
    modTest.views.renderPane()
    mountMarket(owner)
    await owner.refreshInventory()
    await settle()
    detailReply.resolve({ ...listing })
    detailReply = undefined
    await settle()
    assert.doesNotMatch(html, /class="mc-detail"/)
    assert.equal(count('marketplace_stage'), stages)
  }
})

test('a new root drops old rows before mounting and waits for inventory and checked receipts', async t => {
  await startInstalled(t)
  await click('detail')
  assert.match(html, /class="mc-detail"/)
  const stages = count('marketplace_stage')
  const reads = count('marketplace_mod_detail')
  const inventory = Promise.withResolvers()
  receiptReply = Promise.withResolvers()
  state.config.paths = { ...state.config.paths, modsDir: 'test/other-mods' }
  modTest.views.renderPane()
  assert.doesNotMatch(html, /class="mc-detail"|data-mc="remove"|Example/)
  assert.equal(state.mods, undefined)
  mountMarket({ ...owner, refreshInventory: () => inventory.promise.then(owner.refreshInventory) })
  selectMarketTab('Browse mods')
  await settle()
  assert.match(html, /data-mc="review"[^>]*disabled/)
  await click('review')
  receiptReply.resolve([])
  receiptReply = undefined
  await settle()
  await click('review')
  assert.equal(count('marketplace_mod_detail'), reads)
  inventory.resolve()
  await settle()
  receiptReply = Promise.withResolvers()
  const check = loadReceipts()
  await click('review')
  assert.equal(count('marketplace_stage'), stages)
  receiptReply.resolve([])
  receiptReply = undefined
  await check
  answers.push(false)
  await click('review')
  assert.equal(count('marketplace_stage'), stages + 1)
})

test('a prerequisite round trip retains the chosen file and restores the installed row focus', async t => {
  await startInstalled(t)
  const id = 'mc-receipt-' + key
  assert.ok(html.includes('id="' + id + '"'))
  const row = { focus() { this.focused = true } }
  t.mock.method(document, 'getElementById', name => name === id ? row : null)
  const prerequisite = featuredId + '-aabbccdd00112233'
  detailReply = Promise.withResolvers()
  detailReply.resolve({
    ...listing, requiredTool: ['VISE Runner', prerequisite],
    files: [file, { ...file, id: 'second', latest: false }],
  })
  await click('detail')
  detailReply = undefined
  await choose('file', 'second')
  await click('prerequisite', prerequisite)
  await click('back')
  assert.match(html, /value="second" selected/)
  await click('back')
  assert.equal(row.focused, true)
})

test('filter changes discard both late details and late install intents', async () => {
  await startBrowse()
  const stages = count('marketplace_stage')
  for (const action of ['detail', 'review']) {
    detailReply = Promise.withResolvers()
    await click(action)
    root.onchange({ target: { id: 'mc-category', value: 'Native' } })
    await settle()
    detailReply.resolve({ ...listing })
    detailReply = undefined
    await settle()
    assert.doesNotMatch(html, /class="mc-detail"/)
    assert.equal(count('marketplace_stage'), stages)
    await click('reset')
  }
})

test('Escape dismisses a pending read and suppresses its late failure', async () => {
  await startBrowse()
  detailReply = Promise.withResolvers()
  await click('detail')
  let handled = false
  root.onkeydown({ key: 'Escape', preventDefault() { handled = true } })
  detailReply.reject(new Error('abandoned detail'))
  detailReply = undefined
  await settle()
  assert.ok(handled)
  assert.doesNotMatch(html, /abandoned detail/)
  await click('detail')
  assert.match(html, /class="mc-detail"/)
  await click('back')
})

test('a changed installation cannot receive a late stage request', async () => {
  await startBrowse()
  const stages = count('marketplace_stage')
  detailReply = Promise.withResolvers()
  await click('review')
  state.config.paths.modsDir = 'test/second'
  detailReply.resolve({ ...listing })
  detailReply = undefined
  await settle()
  state.config.paths.modsDir = ''
  assert.equal(count('marketplace_stage'), stages)
})

test('a pending save cannot redirect the staging folder', async () => {
  await startBrowse()
  const stages = count('marketplace_stage')
  saveReply = Promise.withResolvers()
  await click('review')
  state.config.paths.modsDir = 'test/other-mods'
  saveReply.resolve()
  saveReply = undefined
  await settle()
  state.config.paths.modsDir = ''
  assert.equal(count('marketplace_stage'), stages)
  assert.match(html, /folders changed/)
})

test('removal requires a current receipt and settled launcher folders before asking', async t => {
  const before = await startInstalled(t)
  const seen = prompts.length
  state.pendingPaths = new Set([Promise.resolve(true)])
  await click('remove')
  delete state.pendingPaths
  state.config.paths = { ...state.config.paths, modsDir: 'test/another-installation' }
  await click('remove')
  assert.equal(prompts.length, seen)
  assert.equal(count('marketplace_remove'), before)
})

test('a delayed removal approval cannot authorize the same mod and version at a new root', async t => {
  const before = await startInstalled(t)
  const answer = Promise.withResolvers()
  answers.push(answer.promise)
  await click('remove')
  assert.match(prompts.at(-1)[0], /Remove Example/)
  state.config.paths = { ...state.config.paths, larpExe: 'test/other/vodka.exe' }
  receipts = [{ ...receipt }]
  await loadReceipts()
  answer.resolve(true)
  await settle()
  assert.equal(count('marketplace_remove'), before)
})

test('removal rechecks both the receipt and folders after persistence', async t => {
  const before = await startInstalled(t)
  const paths = state.config.paths
  for (const change of ['paths', 'pending', 'receipt']) {
    saveReply = Promise.withResolvers()
    answers.push(true)
    await click('remove')
    if (change === 'paths') state.config.paths = { ...paths, gameDir: 'test/other-game' }
    if (change === 'pending') state.pendingPaths = new Set([Promise.resolve(true)])
    if (change === 'receipt') {
      receipts = [{ ...receipt, version: 'v2' }]
      await loadReceipts()
    }
    saveReply.resolve()
    saveReply = undefined
    await settle()
    assert.equal(count('marketplace_remove'), before, change)
    state.config.paths = paths
    delete state.pendingPaths
  }
})

test('confirmed removal passes the approved installation, key and version exactly once', async t => {
  const before = await startInstalled(t)
  answers.push(true)
  await click('remove')
  assert.equal(count('marketplace_remove'), before + 1)
  const { args } = calls.findLast(c => c.command === 'marketplace_remove')
  assert.deepEqual(args, { config: state.config, key, version: receipt.version })
  assert.notEqual(args.config, state.config)
  assert.doesNotMatch(html, /data-mc="remove"/)
})

test('a path change during either confirmation discards the staged files and stops the review', async () => {
  const installs = count('marketplace_install')
  for (const step of [1, 2]) {
    await startBrowse()
    const begins = prompts.length
    const cancels = count('marketplace_cancel')
    const answer = Promise.withResolvers()
    preview.verified = false
    if (step === 2) answers.push(true)
    answers.push(answer.promise)
    await click('review')
    assert.equal(prompts.length, begins + step)
    state.config.paths.gameDir = 'test/other-game'
    answer.resolve(true)
    await settle()
    delete state.config.paths.gameDir
    preview.verified = true
    assert.equal(prompts.length, begins + step, 'no further confirmation after an invalidation')
    assert.equal(count('marketplace_install'), installs)
    assert.equal(count('marketplace_cancel'), cancels + 1)
    assert.match(html, /folders changed/)
  }
})

test('conflicting loaders with more than one file cannot offer an install action', async () => {
  await startBrowse()
  state.mods.vise = { enabled: false }
  detailReply = Promise.withResolvers()
  detailReply.resolve({ ...listing, title: 'ViceHook', files: [file, { ...file, id: 'alternate' }] })
  await click('detail')
  detailReply = undefined
  state.mods.vise = null
  assert.match(html, /A loader is already installed/)
  assert.doesNotMatch(html, /id="mc-detail-review"/)
  await click('back')
})

test('Show more requests each page once and a newer filter wins', async () => {
  await startBrowse()
  await click('reset')
  const before = count('marketplace_browse')
  browseReply = Promise.withResolvers()
  await click('more')
  await click('more')
  const requests = count('marketplace_browse') - before
  const late = browseReply
  browseReply = undefined
  await click('reset')
  late.resolve({ mods: [{ ...listing, title: 'Old page' }], sources: [], total: 1, categories: [] })
  await settle()
  assert.equal(requests, 1)
  assert.doesNotMatch(html, /Old page/)
  assert.match(html, /data-mc="more"/)
})

test('gallery keeps the page mounted, loads thumbnails lazily and follows RTL keys', async t => {
  await startBrowse()
  detailReply = Promise.withResolvers()
  detailReply.resolve({ ...listing, pictures: 3 })
  await click('detail')
  detailReply = undefined
  const before = paneRenders
  const hero = { hidden: true }
  let focused = -1
  const buttons = [0, 1, 2].map(i => ({
    dataset: { key: String(i) }, pressed: String(i === 0),
    setAttribute(name, value) { if (name === 'aria-pressed') this.pressed = value },
    focus() { focused = i },
  }))
  t.mock.method(root, 'querySelector', selector => selector.includes('mc-gallery') ? hero : null)
  t.mock.method(root, 'querySelectorAll', selector => selector.includes('mc-strip') ? buttons : [])
  t.after(() => { delete document.documentElement.dir })
  await click('image', '1')
  assert.equal(paneRenders, before)
  assert.equal(html.match(/loading="lazy"/g)?.length, 3)
  assert.equal(hero.src, 'http://market-img.localhost/' + key + '-1')
  assert.equal(hero.hidden, false)
  assert.deepEqual(buttons.map(b => b.pressed), ['false', 'true', 'false'])
  await click('image', '999')
  assert.equal(hero.src, 'http://market-img.localhost/' + key + '-1')
  document.documentElement.dir = 'rtl'
  const press = (key, index) => root.onkeydown({
    key, preventDefault() {}, target: { closest: () => buttons[index] },
  })
  press('ArrowRight', 1)
  assert.equal(focused, 0)
  assert.equal(hero.src, 'http://market-img.localhost/' + key + '-0')
  press('End', 0)
  assert.equal(focused, 2)
  assert.equal(hero.src, 'http://market-img.localhost/' + key + '-2')
  assert.deepEqual(buttons.map(b => b.pressed), ['false', 'false', 'true'])
  assert.equal(paneRenders, before)
  await click('back')
})

test('favorites retain only bounded opaque IDs and survive blocked WebView storage', t => {
  const saved = window.localStorage
  t.after(() => { window.localStorage = saved })
  let data = JSON.stringify([key, key, [key], null, {}, 'http://example.org/page', '../file', key.toUpperCase()])
  window.localStorage = { getItem: () => data, setItem: (_, next) => { data = next } }
  const list = modFavorites()
  assert.deepEqual(list.list(), [key])
  assert.equal(list.toggle('https://example.org'), 'invalid')
  assert.equal(list.toggle(key), 'saved')
  assert.equal(data, '[]')
  for (const malformed of ['{', '{}', 'null', 'x'.repeat(18000)]) {
    data = malformed
    assert.deepEqual(modFavorites().list(), [])
  }
  const ids = Array.from({ length: favoriteLimit + 1 }, (_, i) => featuredId + '-' + i.toString(16).padStart(16, '0'))
  data = JSON.stringify(ids)
  const full = modFavorites()
  assert.equal(full.list().length, favoriteLimit)
  assert.equal(full.toggle(key), 'full')
  assert.equal(full.toggle(ids[0]), 'saved')
  assert.equal(full.toggle(key), 'saved')
  assert.ok(modFavorites().has(key))
  window.localStorage = {
    getItem() { throw new Error('disabled') },
    setItem() { throw new Error('unavailable') },
  }
  const local = modFavorites()
  assert.equal(local.toggle(key), 'session')
  assert.ok(local.has(key))
  assert.equal(local.toggle(key), 'session')
  assert.deepEqual(local.list(), [])
})

test('card and detail share a favorite without a new catalog request or pane redraw', async () => {
  await startBrowse()
  await click('reset')
  assert.match(html, /data-mc="favorite"[^>]*aria-pressed="false"[^>]*aria-label="Favorite · Example"/)
  const before = paneRenders
  const requests = calls.length
  const card = await click('favorite')
  assert.equal(card['aria-pressed'], 'true')
  assert.equal(card.title, 'Remove from favorites')
  assert.equal(paneRenders, before)
  assert.equal(calls.length, requests)
  assert.deepEqual([...storage.values()], [JSON.stringify([key])])
  await click('detail')
  assert.match(html, /data-mc="favorite"[^>]*aria-pressed="true"/)
  const detail = await click('favorite')
  assert.equal(detail['aria-pressed'], 'false')
  assert.equal(paneRenders, before + 1)
  assert.deepEqual([...storage.values()], ['[]'])
  await click('back')
  assert.match(html, /data-mc="favorite"[^>]*aria-pressed="false"/)
})

test('priority sorting preserves the requested page, filters and focused star', async t => {
  await startBrowse()
  await choose('source', featuredId)
  await choose('category', 'Native')
  await click('favorite')
  await choose('sort', 'favorites')
  assert.match(html, /value="favorites" selected>Favorites first/)
  await click('more')
  const query = { query: '', source: featuredId, category: 'Native', sort: 'first', first: [key], page: 2 }
  assert.deepEqual(lastQuery(), query)
  const button = { id: 'mc-favorite-' + key, focus() { this.focused = true } }
  t.mock.method(document, 'getElementById', id => id === button.id ? button : null)
  document.activeElement = button
  t.after(() => { document.activeElement = null })
  await click('favorite')
  assert.equal(button.focused, true)
  assert.deepEqual(lastQuery(), { ...query, first: [] })
  document.activeElement = null
  await click('detail')
  const before = paneRenders
  await click('favorite')
  assert.equal(paneRenders, before, 'a reordered background page must not close the detail')
  assert.deepEqual(lastQuery(), query)
  await click('back')
  await click('reset')
  await click('favorite')
})

test('Installed first sends only distinct, checked receipt IDs and refreshes after removal', async () => {
  await startBrowse()
  receipts = [receipt, receipt, { ...receipt, key: '../x' }, { ...receipt, key: [key] }]
  await loadReceipts()
  await choose('sort', 'installed')
  assert.match(html, /value="installed" selected>Installed first/)
  assert.deepEqual(lastQuery().first, [key])
  await click('more')
  const before = count('marketplace_browse')
  await click('favorite')
  await click('favorite')
  await loadReceipts()
  assert.equal(count('marketplace_browse'), before)
  receipts = []
  await loadReceipts()
  assert.deepEqual(lastQuery().first, [])
  assert.equal(lastQuery().page, 2)
  await click('reset')
  assert.equal(lastQuery().sort, 'newest')
  assert.ok(!Object.hasOwn(lastQuery(), 'first'))
})

test('changing favorites during Show more keeps that page and never draws its stale order', async () => {
  await startBrowse()
  await choose('sort', 'favorites')
  const before = paneRenders
  const queries = count('marketplace_browse')
  browseReply = Promise.withResolvers()
  await click('more')
  await click('favorite')
  assert.equal(count('marketplace_browse'), queries + 1)
  const late = browseReply
  browseReply = undefined
  late.resolve({ mods: [{ ...listing, title: 'Old order' }], sources: [], total: 1, categories: [] })
  await settle()
  assert.equal(paneRenders, before + 1)
  assert.equal(count('marketplace_browse'), queries + 2)
  assert.equal(lastQuery().page, 2)
  assert.deepEqual(lastQuery().first, [key])
  assert.doesNotMatch(html, /Old order/)
  await click('reset')
  await click('favorite')
})
