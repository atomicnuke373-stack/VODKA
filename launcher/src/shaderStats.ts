// "PROGRESS" counts all containers. "prepared" counts successful containers
// in its numerator and lists skipped containers separately.
export class ShaderStats {
  done: number | null = null
  total: number | null = null
  cached: number | null = null
  newlyTranslated: number | null = null
  pipelines: number | null = null
  driver: { reused: number, created: number } | null = null
  skipped: number | null = null
  compatibility = false
  compileLimit: { reason: 'commit' | 'ram', workers: number } | null = null

  private acceptPipelineCounts(reused: number, created: number, limit = this.total): boolean {
    const total = reused + created
    if (!Number.isSafeInteger(total) || (limit != null && total > limit) ||
        (this.newlyTranslated != null && total !== this.pipelines)) return false
    this.pipelines = total
    this.driver = { reused, created }
    return true
  }

  driverSummary(t: (text: string) => string, locale?: string): string {
    if (!this.driver || this.pipelines !== this.driver.reused + this.driver.created) return ''
    return t('Pipelines reused') + ' ' + this.driver.reused.toLocaleString(locale) + ' · ' +
      t('Pipelines created') + ' ' + this.driver.created.toLocaleString(locale)
  }

  ingest(text: string): boolean {
    // This is the cap for new work, independent of progress and the size of the worker pool.
    if (text === 'COMPILE_LIMIT none 0') {
      this.compileLimit = null
      return true
    }
    const limit = text.match(/^COMPILE_LIMIT (commit|ram) ([12])$/)
    if (limit) {
      this.compileLimit = { reason: limit[1] === 'commit' ? 'commit' : 'ram', workers: Number(limit[2]) }
      return true
    }

    const prepared = text.match(/^\s*prepared\s+(\d+)\/(\d+) shaders \((\d+) cached, (\d+) newly translated, (\d+) pipelines, (\d+) skipped\)/i)
    if (prepared) {
      const [ok, total, cached, translated, pipelines, skipped] = prepared.slice(1).map(Number)
      this.compileLimit = null
      this.compatibility = false
      this.done = ok + skipped
      this.total = total
      this.cached = cached
      this.newlyTranslated = translated
      if (this.pipelines !== pipelines) this.driver = null
      this.pipelines = pipelines
      this.skipped = skipped
      return true
    }

    const progress = text.match(/^\s*PROGRESS\s+(\d+)\/(\d+)/i)
    const counts = progress ?? text.match(/^\s*programs\s+(\d+)\s+translated\s+of\s+(\d+)/i)
    if (counts) {
      this.done = Number(counts[1])
      this.total = Number(counts[2])
      this.compatibility = !progress
      // Only the final prepared report may establish readiness. Cache hits
      // include work still in the driver. Pipeline counts are finished checks.
      if (progress && this.newlyTranslated == null) {
        const live = text.slice(progress[0].length).match(/^ cache_hits=(\d+) reused=(\d+) created=(\d+)$/)
        if (live) {
          const [cached, reused, created] = live.slice(1).map(Number)
          if (Number.isSafeInteger(cached) && cached <= this.total && this.done <= this.total &&
              this.acceptPipelineCounts(reused, created, this.done)) this.cached = cached
        }
      }
      return true
    }

    // This summary comes just before the final prepared line. Its first
    // number alone is only the reused subset, even when it is zero.
    if (/^\s*pipelines\s+\d+\s+reused\b/i.test(text)) {
      const pair = text.match(/^\s*pipelines\s+(\d+) reused, (\d+) created\s*$/i)
      return !!pair && this.acceptPipelineCounts(Number(pair[1]), Number(pair[2]))
    }

    // Legacy translate reports pipelines per stage. Duplicate input containers
    // say nothing about disk cache hits.
    const hits = text.match(/\b(?:cached|cache\s*hits?)[=:\s]+(\d+)/i)
    const pipes = text.match(/\bpipelines[=:\s]+(\d+)/i)
    const stage = text.match(/\bvalidated,\s+(\d+) pipelines\b/i)
    if (hits) this.cached = Number(hits[1])
    if (pipes) this.pipelines = Number(pipes[1])
    else if (stage) this.pipelines = (this.pipelines ?? 0) + Number(stage[1])
    return !!(hits || pipes || stage)
  }

  get label(): string {
    return this.compatibility ? 'Translated' : 'Processed'
  }

  summary(interrupted: boolean, t: (text: string) => string = text => text, locale?: string): string {
    const incomplete = interrupted || (!this.compatibility && this.done != null && this.total != null && this.done < this.total)
    const parts = [incomplete ? t('Shader preparation incomplete') : t('Shader preparation finished')]
    if (this.done != null && this.total != null) {
      parts.push(t(this.label) + ' ' + this.done.toLocaleString(locale) + ' / ' + this.total.toLocaleString(locale))
    }
    if (this.cached != null) parts.push(t('Cached') + ' ' + this.cached.toLocaleString(locale))
    if (this.newlyTranslated != null) parts.push(t('Newly translated') + ' ' + this.newlyTranslated.toLocaleString(locale))
    if (this.pipelines != null) parts.push(t('Pipelines') + ' ' + this.pipelines.toLocaleString(locale))
    const detail = this.driverSummary(t, locale)
    if (detail) parts.push(detail)
    if (this.skipped != null) parts.push(t('Skipped') + ' ' + this.skipped.toLocaleString(locale))
    return parts.join(' · ')
  }
}
