import assert from 'node:assert/strict'
import { registerHooks } from 'node:module'
import { setImmediate as settle } from 'node:timers/promises'
import test from 'node:test'
import { LAUNCHER_LANGUAGES, setLanguage, t } from '../src/i18n.ts'
import {
  canStage, featuredId, formatSize, installLabel, oneChoice, sourceAddress, validKey,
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
globalThis.window = globalThis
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
const calls = []
const prompts = []
const answers = []
globalThis.modTest = {
  state,
  views: { renderPane() { html = renderMarket('<div id="original-mod-switches"></div>', false) } },
  setNotice() {}, flushPendingWrites() {}, saveConfig() {}, listen: () => () => {},
  convertFileSrc: (id, scheme) => 'http://' + scheme + '.localhost/' + id,
  confirmAction(...args) { prompts.push(args); return answers.shift() },
  async invoke(command, args) {
    calls.push({ command, args })
    switch (command) {
      case 'marketplace_installed': return receipts
      case 'marketplace_browse': return {
        mods: [listing, { ...listing, title: 'Filtered', adult: true }], total: 1,
        sources: [{ id: featuredId, enabled: true, name: 'GitHub' }], categories: [],
      }
      case 'marketplace_mod_detail': return { ...listing, key: args.key }
      case 'marketplace_stage': return { ...preview }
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
const { mountMarket, renderMarket, previewBody, selectMarketTab, loadReceipts } =
  await import('../src/marketplace/catalog.ts')
const click = async (mc, target = key) => {
  root.onclick({
    target: { closest: () => ({ dataset: { mc, key: target } }) },
    preventDefault() {}, stopPropagation() {},
  })
  await settle()
}
const count = command => calls.filter(c => c.command === command).length
const owner = { change: action => action(), blocked: () => false }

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
