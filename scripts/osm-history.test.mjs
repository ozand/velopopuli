import test from 'node:test'
import assert from 'node:assert/strict'
import { query, snapshot, compare } from './osm-history.mjs'
const date = '2024-01-02T00:00:00Z'
const way = {
  type: 'way',
  id: 10,
  timestamp: '2023-01-01T00:00:00Z',
  tags: { highway: 'path' },
  geometry: [
    { lat: 10, lon: 20 },
    { lat: 10, lon: 21 }
  ]
}
test('history and current samples use the same bounded point', () => {
  assert.equal(query(10, 20, date).replace('[date:"' + date + '"]', ''), query(10, 20))
  assert.match(query(10, 20), /around:80,10,20/)
  for (const bad of ['2024-02-31T00:00:00Z', '2099-01-01T00:00:00Z', '']) assert.throws(() => query(10, 20, bad))
  assert.throws(() => query(91, 0, date))
})
test('unavailable history is not reported as construction', () => {
  for (const r of [{ remark: 'timeout', elements: [] }, {}, { elements: [{ ...way, timestamp: '2025-01-01T00:00:00Z' }] }])
    assert.throws(() => snapshot(r, date))
  assert.throws(() => compare(new Map(), new Map()))
})
test('separate changed ways from new IDs and ignore renamed streets', () => {
  const before = snapshot({ elements: [way, { ...way, id: 2 }, { ...way, id: 3 }, { ...way, id: 4 }] }, date)
  const now = snapshot({
    elements: [
      { ...way, tags: { highway: 'path', name: 'Park' } },
      { ...way, id: 2, geometry: way.geometry.slice().reverse() },
      { ...way, id: 3, tags: { highway: 'cycleway' } },
      { ...way, id: 5 }
    ]
  })
  assert.deepEqual(compare(before, now), { historicalOnly: [4], currentOnly: [5], changedGeometryOrTags: [2, 3] })
})
