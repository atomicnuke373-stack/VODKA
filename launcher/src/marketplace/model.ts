// Catalog values come from publishers. Keep file names and addresses as data.
export type Section = 'browse' | 'installed' | 'sources'
export const marketTabs: Record<Section, string> = {
  browse: 'Browse mods',
  installed: 'Installed',
  sources: 'Sources',
}
export type Source = {
  id: string
  name: string
  url: string
  enabled: boolean
  count: number
  format: string
  message?: string | null
  stale: boolean
  hasMore: boolean
}
export type Listing = {
  key: string
  title: string
  author: string
  summary: string
  version: string | null
  categories: string[]
  tags: string[]
  updatedAt?: string | null
  fileSizeBytes?: number | null
  pageUrl?: string | null
  pictures: number
  pictureOnPage?: boolean
  adult?: boolean
  requiredTool?: [string, string]
}
export type MarketFile = {
  id: string
  name: string
  version: string | null
  sizeBytes: number | null
  sizeHint?: number | null
  delivery: { kind: 'direct' | 'page'; url: string }
  sha256: string | null
  latest: boolean
}
export type Detail = Listing & {
  sourceName: string
  files: MarketFile[]
  descriptionHtml: string
  requirements: string[]
  history: { version: string; notesHtml: string }[]
}
export type Receipt = { key: string; title: string; version: string; repo?: string | null }
export type Results = {
  mods: Listing[]
  total: number
  hasMore: boolean
  sources: Source[]
  categories: { name: string; count: number }[]
}
export type Preview = {
  token: string
  package: Receipt
  host: string
  bytes: number
  sha256: string
  fileName: string
  sourceName: string
  requirements: string[]
  verified: boolean
  files: string[]
  replacing: boolean
}
export type Progress = { key: string; bytes: number; total: number | null }

export const featuredId = '6769746875623031'

export function validKey(key: unknown): key is string {
  return typeof key === 'string' && /^[0-9a-f]{16}-[0-9a-f]{16}$/.test(key)
}

export const favoriteLimit = 256

// Store only opaque IDs. A WebView with storage disabled still supports a session list.
export function modFavorites() {
  const storageKey = 'vodka.mod-favorites.v1'
  const keys = new Set<string>()
  try {
    const raw = window.localStorage.getItem(storageKey)
    if (raw && raw.length <= 16384) {
      const saved: unknown = JSON.parse(raw)
      if (Array.isArray(saved)) {
        for (const key of saved) {
          if (validKey(key)) keys.add(key)
          if (keys.size === favoriteLimit) break
        }
      }
    }
  } catch {
    // An unavailable or corrupt local list must not block the catalog.
  }
  return {
    has: (key: string) => keys.has(key),
    list: () => [...keys],
    toggle(key: string) {
      if (!validKey(key)) return 'invalid'
      if (!keys.delete(key)) {
        if (keys.size >= favoriteLimit) return 'full'
        keys.add(key)
      }
      try {
        window.localStorage.setItem(storageKey, JSON.stringify([...keys]))
        return 'saved'
      } catch {
        return 'session'
      }
    },
  }
}

export function sourceAddress(input: string): string | null {
  const raw = input.trim()
  if (/^[\w-]+\/(?!\.{1,2}$)[\w.-]+$/.test(raw)) return 'https://github.com/' + raw
  if (!/^https:\/\//i.test(raw) || /[\x00-\x20\\]/.test(raw)) return null
  try {
    const url = new URL(raw)
    if (!url.host || url.username || url.password) return null
    // Show an immediate error for obvious local addresses. The backend also
    // checks resolved addresses and each redirect before connecting.
    const host = url.hostname.replace(/\.$/, '')
    if (!host.includes('.') && !host.startsWith('[')) return null
    if (
      /(?:^|\.)localhost$|^127\.|^0\.|^10\.|^169\.254\.|^192\.168\.|^172\.(?:1[6-9]|2\d|3[01])\.|^\[::1?\]$/i.test(
        host,
      )
    )
      return null
    url.hash = ''
    return url.href
  } catch {
    return null
  }
}

export function canStage(file: MarketFile, github = false): boolean {
  return (
    file.delivery.kind === 'direct' &&
    !!sourceAddress(file.delivery.url) &&
    /^https:\/\//i.test(file.delivery.url) &&
    /^[^/\\:*?"<>|\x00-\x1f]+\.(?:zip|asi|dll|luau)$/i.test(file.name) &&
    (file.sizeBytes === null ||
      (Number.isSafeInteger(file.sizeBytes) && file.sizeBytes > 0 && file.sizeBytes <= 256 * 1024 * 1024)) &&
    (file.sha256 === null ? !github : /^[0-9a-f]{64}$/i.test(file.sha256))
  )
}

export function formatSize(n?: number | null): string {
  if (!n || !Number.isFinite(n) || n < 0) return ''
  return n >= 1048576 ? (n / 1048576).toFixed(1) + ' MiB' : Math.max(1, Math.round(n / 1024)) + ' KiB'
}

export function installLabel(receipt: Receipt | undefined, offered: string | null): string {
  if (!receipt) return 'Install'
  const parse = (s: string) => /^v?(\d+(?:\.\d+){0,4})$/i.exec(s.trim())?.[1].split('.').map(Number)
  const before = parse(receipt.version)
  const next = parse(offered || '')
  if (before && next) {
    for (let i = 0; i < Math.max(before.length, next.length); i++) {
      const diff = (next[i] || 0) - (before[i] || 0)
      if (diff) return diff > 0 ? 'Update' : 'View release'
    }
    return 'Repair'
  }
  return receipt.version === offered ? 'Repair' : 'View release'
}

// Don't silently pick the first file of a release containing competing variants.
export function oneChoice(files: MarketFile[], github: boolean): MarketFile | undefined {
  const latest = files.filter((f) => f.latest && canStage(f, github))
  return latest.length === 1 ? latest[0] : undefined
}
