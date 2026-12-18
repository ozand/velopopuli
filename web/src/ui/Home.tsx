import { useEffect, useMemo, useState } from 'react'
import { errorText } from '../bridge'
import { fmtDist, fmtEle, fmtTime } from '../core/fmt'
import { api, useSettings, useStored } from '../state'
import type { ConnectorEntry, Planned, RecordingReview, RideRequest, RouteImportResult, RouteMeta, TrackMatching } from '../types'
import { RemoteImport } from './RemoteImport'
import { RideSetup, TrackMatchingSelect } from './RideSetup'

type LatLon = [number, number]

export function RoutePreview({ outline, pieces, repairs }: { outline?: LatLon[]; pieces?: LatLon[][]; repairs?: LatLon[][] }): React.JSX.Element {
  const paths = useMemo(() => {
    const recorded = pieces ?? [outline ?? []]
    const proposed = repairs ?? []
    const points = recorded.concat(proposed).flat()
    if (points.length < 2) return { recorded: '', proposed: '' }
    const cos = Math.cos((points[0][0] * Math.PI) / 180)
    const xs = points.map((p) => p[1] * cos)
    const ys = points.map((p) => -p[0])
    const minX = Math.min(...xs)
    const minY = Math.min(...ys)
    const scale = Math.min(220 / (Math.max(...xs) - minX || 1), 100 / (Math.max(...ys) - minY || 1))
    const offX = (240 - (Math.max(...xs) - minX) * scale) / 2
    const offY = (120 - (Math.max(...ys) - minY) * scale) / 2
    const draw = (lines: LatLon[][]): string =>
      lines
        .map((line) =>
          line.map(([lat, lon], i) => `${i ? 'L' : 'M'}${(offX + (lon * cos - minX) * scale).toFixed(1)} ${(offY + (-lat - minY) * scale).toFixed(1)}`).join('')
        )
        .join('')
    return { recorded: draw(recorded), proposed: draw(proposed) }
  }, [outline, pieces, repairs])
  return (
    <svg viewBox="0 0 240 120" className="route-preview" aria-hidden="true">
      <path d={paths.recorded} />
      {paths.proposed && <path d={paths.proposed} strokeDasharray="4 3" />}
    </svg>
  )
}

function ReviewGpx({
  recording,
  onAdded,
  onClose
}: {
  recording: RecordingReview
  onAdded: (route: RouteMeta) => void
  onClose: () => void
}): React.JSX.Element {
  const { settings } = useSettings()
  const [proposals, setProposals] = useState<Partial<Record<number, Planned>>>({})
  const [busy, setBusy] = useState(false)
  const [saving, setSaving] = useState(false)
  const [error, setError] = useState('')
  const plan = async (index: number): Promise<void> => {
    setBusy(true)
    setError('')
    const gap = recording.gaps[index]
    try {
      const proposed = await api.routes.planGap(gap.from, gap.to)
      setProposals((current) => ({ ...current, [index]: proposed }))
    } catch (err) {
      setError(`Could not repair gap ${index + 1}. ${errorText(err)}`)
    } finally {
      setBusy(false)
    }
  }
  const save = async (): Promise<void> => {
    const repairs = recording.gaps.map((_, index) => proposals[index]?.gpx)
    if (!repairs.every((repair) => repair !== undefined)) return
    setSaving(true)
    setError('')
    try {
      onAdded(await api.routes.saveRepaired(recording.name, recording.text, repairs))
    } catch (err) {
      setError(errorText(err))
      setSaving(false)
    }
  }
  const lines = recording.gaps.flatMap(({ from, to }, index) => {
    const proposal = proposals[index]
    return proposal ? [[from, ...proposal.line, to]] : []
  })
  return (
    <div className="modal-backdrop">
      <div className="modal gpx-review" role="dialog" aria-modal="true" aria-label="Review GPX gaps">
        <h2>Review GPX gaps</h2>
        <p>{recording.name}</p>
        <RoutePreview pieces={recording.outline} repairs={lines} />
        <p className="muted">Dashes show proposed repairs. Planning sends the ends of that gap to BRouter.</p>
        <ol>
          {recording.gaps.map((gap, index) => (
            <li key={index}>
              <span>
                {fmtDist(gap.distance, settings.units, 2)} gap{gap.seconds === null ? '' : ` · ${fmtTime(gap.seconds)}`}
              </span>{' '}
              {proposals[index] ? (
                <button disabled={busy || saving} onClick={() => setProposals((current) => ({ ...current, [index]: undefined }))}>
                  Undo repair
                </button>
              ) : (
                <button disabled={busy || saving} onClick={() => void plan(index)}>
                  Plan repair
                </button>
              )}
            </li>
          ))}
        </ol>
        {busy && <p role="status">Planning repair…</p>}
        {error && (
          <p className="error" role="alert">
            {error}
          </p>
        )}
        <div className="row">
          <button autoFocus disabled={saving} onClick={onClose}>
            Cancel import
          </button>
          <button className="primary" disabled={busy || saving || recording.gaps.some((_, index) => !proposals[index])} onClick={() => void save()}>
            Import repaired route
          </button>
        </div>
      </div>
    </div>
  )
}

export function Home({ onRide }: { onRide: (request: RideRequest) => void }): React.JSX.Element {
  const { settings } = useSettings()
  const [routes, saveRoutes] = useStored<RouteMeta[]>('routes', [])
  const [bests] = useStored<Record<string, number>>('bests', {})
  const [error, setError] = useState('')
  const [dragging, setDragging] = useState(false)
  const [demo, setDemo] = useState<RouteMeta | null>(null)
  const [tracks, setTracks] = useState<RouteMeta[]>([])
  const [setup, setSetup] = useState<{ route: RouteMeta; room?: string } | null>(null)
  const [joining, setJoining] = useState(false)
  const [room, setRoom] = useState('')
  /** Connected services whose rides can be imported as routes. */
  const [sources, setSources] = useState<ConnectorEntry[]>([])
  const [importing, setImporting] = useState<ConnectorEntry | null>(null)
  const [reviews, setReviews] = useState<RecordingReview[]>([])
  const [reviewNumber, setReviewNumber] = useState(0)
  const [reading, setReading] = useState(false)
  const [normalization, setNormalization] = useState<TrackMatching>('automatic')
  useEffect(() => void api.routes.demoMeta().then(setDemo), [])
  useEffect(() => void api.routes.tracksMeta().then(setTracks), [])
  useEffect(() => void api.connectors.list().then((all) => setSources(all.filter((c) => c.importsRoutes && c.listsRides && c.status.connected))), [])

  const add = (added: RouteMeta[], problems: string[]): void => {
    if (added.length) saveRoutes([...added, ...(routes ?? [])])
    setError(problems.join(' · '))
  }

  const handleImport = (result: RouteImportResult): void => {
    add(
      result.added.map((route) => ({ ...route, normalization })),
      result.problems
    )
    setReviews(result.reviews)
  }

  const nextReview = (): void => {
    setReviews((pending) => pending.slice(1))
    setReviewNumber((n) => n + 1)
  }

  const remove = (route: RouteMeta): void => {
    if (!confirm(`Remove “${route.name}” from your library? Your recorded rides are kept.`)) return
    saveRoutes((routes ?? []).filter((r) => r.id !== route.id))
    void api.kv.del(`route-${route.id}`)
    void api.kv.del(`buildings-${route.id}`)
    void api.kv.del(`scenery-${route.id}`)
    void api.kv.del(`ghosts-${route.id}`)
    void api.kv.del(`segments-${route.id}`)
    void api.kv.del(`places-${route.id}`)
  }

  const onDrop = async (e: React.DragEvent): Promise<void> => {
    e.preventDefault()
    setDragging(false)
    if (reading || reviews.length || !routes) return
    const files = [...e.dataTransfer.files].filter((f) => /\.gpx$/i.test(f.name))
    if (!files.length) return setError('Drop .gpx files to import them.')
    setReading(true)
    const batch: RouteImportResult = { added: [], problems: [], reviews: [] }
    for (const f of files) {
      const name = f.name.replace(/\.gpx$/i, '')
      try {
        const result = await api.routes.reviewText(name, await f.text())
        batch.added.push(...result.added)
        batch.problems.push(...result.problems)
        batch.reviews.push(...result.reviews)
      } catch (err) {
        batch.problems.push(`${name}: ${errorText(err)}`)
      }
    }
    handleImport(batch)
    setReading(false)
  }

  const card = (r: RouteMeta, builtIn: boolean): React.JSX.Element => (
    <div className="card route" key={r.id}>
      <RoutePreview outline={r.preview} />
      <h3 title={r.name}>{r.name}</h3>
      <div className="route-stats">
        <span>{fmtDist(r.distance, settings.units)}</span>
        <span>↗ {fmtEle(r.ascent, settings.units)}</span>
        <span>
          {r.climbs} climb{r.climbs === 1 ? '' : 's'}
        </span>
      </div>
      <div className="route-best">
        {bests?.[r.id]
          ? `Best ${fmtTime(bests[r.id])}`
          : tracks.some((t) => t.id === r.id)
            ? 'Built-in velodrome'
            : builtIn
              ? 'Built-in demo route'
              : 'Not ridden yet'}
      </div>
      <div className="row">
        <button className="primary" onClick={() => setSetup({ route: r })}>
          Ride
        </button>
        {!builtIn && (
          <button className="ghost" onClick={() => remove(r)}>
            Remove
          </button>
        )}
      </div>
    </div>
  )

  return (
    <div
      className={dragging ? 'drop-target dragging' : 'drop-target'}
      onDragOver={(e) => {
        e.preventDefault()
        setDragging(true)
      }}
      onDragLeave={() => setDragging(false)}
      onDrop={(e) => void onDrop(e)}
    >
      <div className="page-head">
        <div>
          <h1>Your routes</h1>
          <p className="muted">Import a GPX from Strava, Komoot, RideWithGPS or your bike computer, or drag files onto this window.</p>
          <TrackMatchingSelect value={normalization} onChange={setNormalization} importing disabled={reading || reviews.length > 0} />
        </div>
        <div className="row">
          <button onClick={() => setJoining(true)}>Join a group ride</button>
          {sources.map((c) => (
            <button key={c.info.id} className={c.info.id} onClick={() => setImporting(c)}>
              Import from {c.info.name}…
            </button>
          ))}
          <button
            className="primary"
            disabled={reading || reviews.length > 0 || !routes}
            onClick={() => {
              setReading(true)
              void api.routes
                .importDialog()
                .then(handleImport, (err) => setError(errorText(err)))
                .finally(() => setReading(false))
            }}
          >
            Import GPX…
          </button>
        </div>
      </div>
      {joining && (
        <div className="card join">
          <label className="field">
            <span>Room code from the host</span>
            <input
              value={room}
              autoFocus
              onChange={(e) =>
                setRoom(
                  e.target.value
                    .toUpperCase()
                    .replace(/[^A-Z0-9-]/g, '')
                    .slice(0, 32)
                )
              }
            />
          </label>
          <div className="row">
            <button
              className="primary"
              disabled={!room}
              onClick={() =>
                void api.group.fetchRoute(room).then(
                  (meta) => {
                    if (!(routes ?? []).some((r) => r.id === meta.id)) saveRoutes([meta, ...(routes ?? [])])
                    setJoining(false)
                    setSetup({ route: meta, room })
                  },
                  (err) => setError(errorText(err))
                )
              }
            >
              Join
            </button>
            <button onClick={() => setJoining(false)}>Cancel</button>
          </div>
        </div>
      )}
      {reviews[0] && (
        <ReviewGpx
          key={reviewNumber}
          recording={reviews[0]}
          onAdded={(route) => {
            add([{ ...route, normalization }], [])
            nextReview()
          }}
          onClose={nextReview}
        />
      )}
      {importing && <RemoteImport connector={importing} onAdded={(route) => add([route], [])} onClose={() => setImporting(null)} />}
      {setup && (
        <RideSetup
          route={setup.route}
          room={setup.room}
          onCancel={() => setSetup(null)}
          onStart={(request) => {
            if (routes && request.normalization && request.normalization !== (setup.route.normalization ?? 'automatic')) {
              saveRoutes(routes.map((r) => (r.id === request.routeId ? { ...r, normalization: request.normalization } : r)))
            }
            setSetup(null)
            onRide(request)
          }}
        />
      )}
      {error && <div className="error">{error}</div>}
      <div className="grid">
        {(routes ?? []).map((r) => card(r, false))}
        {tracks.map((t) => card(t, true))}
        {demo && card(demo, true)}
      </div>
    </div>
  )
}
