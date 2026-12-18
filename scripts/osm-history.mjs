// Standalone diagnostic. Never read a saved ride or write to the application store.
import { pathToFileURL } from 'node:url'

export function query(lat, lon, date) {
  if (![lat, lon].every(Number.isFinite) || Math.abs(lat) > 90 || Math.abs(lon) > 180) throw Error('Expected latitude and longitude in degrees')
  if (
    date !== undefined &&
    (!/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/.test(date) || Date.parse(date) >= Date.now() || new Date(date).toISOString() !== date.replace('Z', '.000Z'))
  )
    throw Error('Use a past UTC date like 2025-01-01T12:00:00Z')
  return `[out:json][timeout:15]${date ? '[date:"' + date + '"]' : ''};way["highway"](around:80,${lat},${lon});out meta geom;`
}

export function snapshot(reply, date) {
  if (reply?.remark || !Array.isArray(reply?.elements)) throw Error('Incomplete Overpass response. Check server availability and history support.')
  const ways = new Map()
  for (const w of reply.elements) {
    if (
      w.type !== 'way' ||
      !Number.isSafeInteger(w.id) ||
      !w.tags?.highway ||
      !w.geometry?.length ||
      !Number.isFinite(Date.parse(w.timestamp)) ||
      (date && Date.parse(w.timestamp) > Date.parse(date))
    )
      throw Error('Unexpected or undated data. Check server history support.')
    const tags = Object.entries(w.tags)
      .filter(([k]) => /^(highway|access|bicycle|footway|cycleway|oneway|surface|width|lanes|bridge|layer|tunnel|segregated|indoor|sidewalk)(:|$)/.test(k))
      .sort()
    ways.set(w.id, JSON.stringify([tags, w.geometry.map((p) => [p.lat, p.lon])]))
  }
  return ways
}

export function compare(before, now) {
  if (!before.size || !now.size) throw Error('Empty sample. History may be unavailable. No changes inferred.')
  return {
    historicalOnly: [...before.keys()].filter((k) => !now.has(k)),
    currentOnly: [...now.keys()].filter((k) => !before.has(k)),
    changedGeometryOrTags: [...now.keys()].filter((k) => before.has(k) && before.get(k) !== now.get(k))
  }
}

async function main([latitude, longitude, date, endpoint = 'https://overpass.private.coffee/api/interpreter']) {
  if (!latitude?.trim() || !longitude?.trim() || !date) throw Error('Usage: node scripts/osm-history.mjs LAT LON UTC_DATE [HTTPS_ENDPOINT]')
  if (new URL(endpoint).protocol !== 'https:') throw Error('An HTTPS Overpass endpoint with historical data is required')
  async function sample(at) {
    const data = query(Number(latitude), Number(longitude), at)
    const response = await fetch(endpoint, { method: 'POST', body: new URLSearchParams({ data }), redirect: 'error', signal: AbortSignal.timeout(25000) })
    if (!response.ok) throw Error('Overpass HTTP ' + response.status)
    const reply = await response.json().catch(() => {
      throw Error('Overpass did not return JSON. Check history support.')
    })
    return snapshot(reply, at)
  }
  const before = await sample(date)
  if (!before.size) throw Error('No historical roads returned. Check the date and history support.')
  console.log(JSON.stringify(compare(before, await sample()), null, 2))
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href)
  main(process.argv.slice(2)).catch((e) => {
    console.error(e.message)
    process.exitCode = 1
  })
