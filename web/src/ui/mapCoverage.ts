import type { RideInit } from '../types'

/** Tile presence and detail requests are independent. A complete reply may have no buildings or tags. */
export function mapStatus({ tiles, tilesPlanned, planned, buildings, ways, stale }: RideInit['mapCoverage']) {
  const hasTiles = tiles != null && tilesPlanned != null && tilesPlanned > 0
  const total = planned * (Number(buildings !== null) + Number(ways !== null))
  if (!hasTiles && !total) return null

  const missingTiles = hasTiles && tiles < tilesPlanned
  const missingDetails = (buildings ?? 0) + (ways ?? 0) < total
  let summary = 'OSM queries · 100% complete'
  if (missingTiles) summary = `Map incomplete · ${tiles}/${tilesPlanned} tiles`
  else if (missingDetails) summary = 'Map details incomplete'
  else if (stale) summary = 'Using older map data'

  const guidance = [
    stale && 'Refresh failed. Using saved data.',
    missingTiles && 'Reopen this route to retry missing tiles.',
    missingDetails && 'Retry missing details after five minutes.',
    stale && !missingTiles && !missingDetails && 'Check your connection and retry later.'
  ]
    .filter(Boolean)
    .join(' ')
  return { summary, guidance, warning: Boolean(guidance) }
}
