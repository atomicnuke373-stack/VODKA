import { strict as assert } from 'node:assert'
import { readFileSync } from 'node:fs'
import { test } from 'node:test'
import { trialPlan } from '../../scripts/lib/trial-plan.mjs'

test('local renderer performance plan covers the complete experimental set', () => {
  const source = readFileSync(new URL('../src-tauri/src/process/performance.rs', import.meta.url), 'utf8')
  const groups = source.split('pub(super) fn apply')[0]
  const rows = [...groups.matchAll(/\("(LARP_[A-Z0-9_]+)",\s*"([^"]+)"\)/g)].map(([, k, v]) => [k, v])
  const { LARP_NO_MODS, LARP_RT, ...expected } = trialPlan('complete-combined').timing.set
  assert.equal(LARP_NO_MODS, '1')
  assert.equal(LARP_RT, 'hardware')
  assert.equal(new Set(rows.map(([k]) => k)).size, rows.length)
  assert.deepEqual(Object.fromEntries(rows), expected)
  assert.ok(!groups.includes('VODKA_TEST_'))
  const applied = source.split('pub(super) fn apply(')[1].split('#[cfg(test)]')[0]
  for (const [key, value] of [
    ['LARP_PIPELINE_BLOB_READ', 'combined'], ['LARP_INFLATE_REUSE', 'workers64'],
    ['LARP_RT_DECODE_REUSE', 'pooled'], ['LARP_RT_DECODE_DISPATCH', 'reuse'],
    ['LARP_SEND_AS_PREPARED_SEARCH', 'regions'], ['LARP_SNAPSHOT_RETURN', 'stream'],
  ]) {
    const allowed = trialPlan(['complete-combined', key, value].join('/'))
    assert.equal(allowed.timing.set[key], value)
    assert.ok(applied.includes('.env("' + key + '", "' + value + '")'))
  }
})

test('the native GPU plan accepts exactly the complete experimental Play settings', () => {
  const launcher = readFileSync(new URL('../src-tauri/src/process/performance.rs', import.meta.url), 'utf8').split('#[cfg(test)]')[0]
  const runtime = readFileSync(new URL('../../crates/larp-gpu/src/local_performance/combined.rs', import.meta.url), 'utf8')
  const values = source => Object.fromEntries([...source.matchAll(/\("(LARP_[A-Z0-9_]+)",\s*"([^"]+)"\)/g)].map(([, k, v]) => [k, v]))
  // Diagnostics and negative test fixtures also contain literal settings.
  // Compare the actual required array and reject duplicate or missing rows.
  const contract = runtime.match(/^const EXPECTED\b[^\n]*=\s*&\[\s*([\s\S]*?)^\];/m)
  assert.ok(contract, 'runtime must declare the list of required launch settings')
  const required = values(contract[1])
  assert.equal(contract[1].match(/^\s*\("LARP_/gm)?.length, Object.keys(required).length)
  assert.equal(Object.keys(required).length, 59)
  assert.deepEqual(required, {
    ...values(launcher), LARP_NO_MODS: '1', LARP_RT: 'hardware', LARP_LAZY_PIPELINES: '0', LARP_RESOLUTION: '3440x1440',
  })
})
