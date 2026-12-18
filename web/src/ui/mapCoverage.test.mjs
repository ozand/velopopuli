import assert from 'node:assert/strict'
import test from 'node:test'
import { mapStatus } from './mapCoverage.ts'

const complete = { tiles: 58, tilesPlanned: 58, planned: 3, ways: 3, buildings: 3, tagged: 0, footprints: 0, stale: false }

test('a tile failure is visible even if every detail request succeeded', () => {
  for (const tiles of [57, 0]) {
    const status = mapStatus({ ...complete, tiles })
    assert.equal(status.warning, true)
    assert.ok(status.summary.includes(`${tiles}/58`))
    assert.match(status.guidance, /retry missing tiles/)
  }
})

test('incomplete detail requests and failed refreshes have separate guidance', () => {
  const partial = mapStatus({ ...complete, ways: 2 })
  assert.equal(partial.warning, true)
  assert.match(partial.guidance, /five minutes/)
  assert.doesNotMatch(partial.guidance, /tiles/)
  const cached = mapStatus({ ...complete, stale: true })
  assert.equal(cached.warning, true)
  assert.match(cached.summary, /older map data/)
  const both = mapStatus({ ...complete, tiles: 50, buildings: 0, stale: true })
  assert.match(both.guidance, /Refresh failed/)
  assert.match(both.guidance, /tiles/)
  assert.match(both.guidance, /five minutes/)
})

test('empty map replies, outlines with no height and disabled layers do not trigger warnings', () => {
  assert.equal(mapStatus(complete).warning, false)
  assert.equal(mapStatus({ ...complete, footprints: 20, buildings: 3, ways: null, tiles: null, tilesPlanned: null }).warning, false)
  assert.equal(mapStatus({ ...complete, buildings: null }).warning, false)
  assert.equal(mapStatus({ ...complete, tiles: null, tilesPlanned: null, ways: null, buildings: null }), null)
  assert.equal(mapStatus({ ...complete, planned: 0, ways: 0, buildings: 0, tiles: 0, tilesPlanned: 0 }), null)
})
