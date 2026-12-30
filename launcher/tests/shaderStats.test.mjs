import assert from 'node:assert/strict'
import test from 'node:test'
import { ShaderStats } from '../src/shaderStats.ts'

test('compile limits change and recover without replacing preparation progress', () => {
  const stats = new ShaderStats()
  stats.ingest('PROGRESS 2/5')
  for (const reason of ['commit', 'ram']) {
    for (const workers of [2, 1]) {
      assert.ok(stats.ingest(`COMPILE_LIMIT ${reason} ${workers}`))
      assert.deepEqual(stats.compileLimit, { reason, workers })
      assert.equal(stats.summary(false), 'Shader preparation incomplete · Processed 2 / 5')
    }
  }
  for (const text of ['COMPILE_LIMIT ram 0', 'COMPILE_LIMIT commit 3', 'COMPILE_LIMIT none 1',
    'COMPILE_LIMIT other 2', 'log: COMPILE_LIMIT none 0', 'COMPILE_LIMIT ram 2 extra']) {
    assert.equal(stats.ingest(text), false)
    assert.deepEqual(stats.compileLimit, { reason: 'ram', workers: 1 })
  }
  assert.ok(stats.ingest('COMPILE_LIMIT none 0'))
  assert.equal(stats.compileLimit, null)
  stats.ingest('COMPILE_LIMIT commit 2')
  stats.ingest('prepared 5/5 shaders (1 cached, 4 newly translated, 4 pipelines, 0 skipped)')
  assert.equal(stats.compileLimit, null)
  assert.equal(stats.pipelines, 4)
})

test('cold and warm runs process the same containers and count skips separately', () => {
  for (const [cached, translated] of [[0, 25753], [25753, 0]]) {
    const stats = new ShaderStats()
    stats.ingest('PROGRESS 25985/25985')
    const line = 'prepared     25753/25985 shaders (' + cached + ' cached, ' + translated + ' newly translated, 25753 pipelines, 232 skipped)'
    stats.ingest(line)
    stats.ingest(line)
    assert.equal(stats.done, 25985)
    assert.equal(stats.total, 25985)
    assert.equal(stats.pipelines, 25753)
    assert.equal(stats.skipped, 232)
    assert.ok(stats.summary(false).includes('Cached ' + cached.toLocaleString()))
    assert.ok(stats.summary(false).includes('Newly translated ' + translated.toLocaleString()))
  }
})

test('compatibility output reports translations and per-stage pipelines, not cache hits', () => {
  const stats = new ShaderStats()
  stats.ingest('containers   42 (7 duplicates skipped)')
  stats.ingest('programs     31 translated of 35 (540 IR instructions)')
  stats.ingest('DXIL         13 emitted of 15 vertex and pixel programs; 13 validated, 11 pipelines')
  stats.ingest('             5 emitted of 5 compute programs; 5 validated, 5 pipelines')
  assert.equal(stats.summary(false), 'Shader preparation finished · Translated 31 / 35 · Pipelines 16')
})

test('partial and interrupted runs retain progress without inventing counts', () => {
  const stats = new ShaderStats()
  stats.ingest('PROGRESS 2/5')
  assert.equal(stats.summary(false), 'Shader preparation incomplete · Processed 2 / 5')
  stats.ingest('PROGRESS 5/5')
  assert.equal(stats.summary(true), 'Shader preparation incomplete · Processed 5 / 5')
  assert.equal(new ShaderStats().summary(true), 'Shader preparation incomplete')
})

test('zero containers and explicit legacy counters keep their zeroes', () => {
  const stats = new ShaderStats()
  stats.ingest('PROGRESS 0/0')
  stats.ingest('prepared     0/0 shaders (no shader containers found)')
  assert.equal(stats.summary(false), 'Shader preparation finished · Processed 0 / 0')
  stats.ingest('cache hits=0 pipelines=0')
  assert.equal(stats.summary(false), 'Shader preparation finished · Processed 0 / 0 · Cached 0 · Pipelines 0')
})

test('a final prepared report supersedes compatibility progress and can be relabeled', () => {
  const stats = new ShaderStats()
  stats.ingest('programs 3 translated of 5')
  assert.equal(stats.label, 'Translated')
  stats.ingest('prepared 4/5 shaders (1 cached, 3 newly translated, 4 pipelines, 1 skipped)')
  assert.equal(stats.summary(false, text => '[' + text + ']', 'en'),
    '[Shader preparation finished] · [Processed] 5 / 5 · [Cached] 1 · [Newly translated] 3 · [Pipelines] 4 · [Skipped] 1')
  assert.equal(stats.label, 'Processed')
  assert.ok(stats.summary(false).includes('Processed 5 / 5'))
})

test('reports both driver totals without treating the reused subtotal as all pipelines', () => {
  const stats = new ShaderStats()
  assert.ok(stats.ingest('pipelines    0 reused, 25758 created'))
  assert.equal(stats.pipelines, 25758)
  assert.equal(stats.driverSummary(s => s, 'en'), 'Pipelines reused 0 · Pipelines created 25,758')
  assert.ok(stats.ingest('prepared     25758/25985 shaders (25752 cached, 0 newly translated, 25758 pipelines, 227 skipped)'))
  assert.match(stats.summary(false, s => s, 'en'), /Pipelines 25,758 · Pipelines reused 0 · Pipelines created 25,758/)
})

test('live cache and pipeline totals are independent and never grant readiness', () => {
  const stats = new ShaderStats()
  assert.ok(stats.ingest('PROGRESS 128/1000 cache_hits=130 reused=110 created=15'))
  assert.equal(stats.done, 128)
  assert.equal(stats.cached, 130) // Includes in-flight workers.
  assert.equal(stats.pipelines, 125)
  assert.equal(stats.newlyTranslated, null)
  assert.ok(stats.ingest('PROGRESS 1000/1000 cache_hits=992 reused=945 created=50'))
  assert.equal(stats.newlyTranslated, null)
  assert.equal(stats.pipelines, 995)
  assert.ok(stats.ingest('pipelines    945 reused, 50 created'))
  assert.ok(stats.ingest('prepared 996/1000 shaders (992 cached, 3 newly translated, 995 pipelines, 4 skipped)'))
  assert.equal(stats.newlyTranslated, 3)
  assert.equal(stats.driverSummary(s => '[' + s + ']', 'en'), '[Pipelines reused] 945 · [Pipelines created] 50')
})

test('bad or mismatched driver counts cannot replace trusted completion totals', () => {
  const stats = new ShaderStats()
  for (const bad of ['PROGRESS 64/100 cache_hits=101 reused=4 created=1',
    'PROGRESS 66/100 cache_hits=60 reused=66 created=1',
    'PROGRESS 67/100 cache_hits=61 reused=7 created=2 extra']) {
    stats.ingest(bad)
    assert.equal(stats.driverSummary(s => s), '')
    assert.equal(stats.cached, null)
    assert.equal(stats.pipelines, null)
  }
  assert.ok(!stats.ingest('pipelines    999999999999999999 reused, 2 created'))
  assert.ok(!stats.ingest('pipelines    99 reused, 5 created'))
  assert.ok(!stats.ingest('pipelines    10 reused, error'))
  assert.ok(stats.ingest('pipelines    90 reused, 8 created'))
  assert.ok(stats.ingest('prepared 97/100 shaders (92 cached, 5 newly translated, 97 pipelines, 3 skipped)'))
  assert.equal(stats.driverSummary(s => s), '')
  assert.equal(stats.pipelines, 97)
  assert.ok(!stats.ingest('pipelines    91 reused, 8 created'))
  assert.equal(stats.pipelines, 97)
})
