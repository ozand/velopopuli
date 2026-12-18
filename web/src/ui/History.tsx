import { useEffect, useRef, useState } from 'react'
import { errorText } from '../bridge'
import { fmtDist, fmtEle, fmtTime, levelFor } from '../core/fmt'
import { api, useBadges, useSettings } from '../state'
import type { Profile, RideSummary } from '../types'
import { Fitness } from './Fitness'
import { UploadButtons } from './Summary'

function rideDate(ride: RideSummary): string {
  return new Date(ride.startedAt).toLocaleString(undefined, { dateStyle: 'medium', timeStyle: 'short' })
}

export function History({ profile, onProfileChange }: { profile: Profile; onProfileChange: (profile: Profile) => void }): React.JSX.Element {
  const { settings } = useSettings()
  const [rides, setRides] = useState<RideSummary[]>()
  const [fitnessRevision, setFitnessRevision] = useState(0)
  const [pendingRide, setPendingRide] = useState<RideSummary | null>(null)
  const [deleting, setDeleting] = useState(false)
  const [error, setError] = useState('')
  const deleteDialog = useRef<HTMLDialogElement>(null)
  const level = levelFor(profile.xp)
  const badges = useBadges()
  const u = settings.units

  useEffect(() => {
    let active = true
    void api.kv.get<RideSummary[]>('rides').then(
      (stored) => {
        if (active) setRides(stored ?? [])
      },
      (err) => {
        if (active) setError(`Could not load rides: ${errorText(err)}`)
      }
    )
    return () => {
      active = false
    }
  }, [])

  useEffect(() => {
    const dialog = deleteDialog.current
    if (!dialog) return
    if (pendingRide && !dialog.open) dialog.showModal()
    if (!pendingRide && dialog.open) dialog.close()
  }, [pendingRide])

  const cancelDeletion = (): void => {
    if (deleting) return
    setPendingRide(null)
    setError('')
  }

  const remove = async (): Promise<void> => {
    if (!pendingRide || deleting) return
    setDeleting(true)
    setError('')
    try {
      const updated = await api.ride.remove(pendingRide.id)
      setRides(updated.rides)
      onProfileChange(updated.profile)
      setFitnessRevision((current) => current + 1)
      setPendingRide(null)
    } catch (err) {
      setError(`Could not delete the ride: ${errorText(err)}`)
    } finally {
      setDeleting(false)
    }
  }

  return (
    <div>
      <div className="page-head">
        <h1>Progress</h1>
      </div>
      <div className="card progress">
        <div className="level-big">
          <div className="level-num">Level {level.level}</div>
          <div className="bar">
            <div style={{ width: `${(level.into / level.span) * 100}%` }} />
          </div>
          <div className="muted small">
            {level.into} / {level.span} XP to level {level.level + 1}
          </div>
        </div>
        <div className="stat">
          <div className="stat-value">{profile.rides}</div>
          <div className="stat-label">Rides</div>
        </div>
        <div className="stat">
          <div className="stat-value">{fmtDist(profile.totalDistance, u, 0)}</div>
          <div className="stat-label">Distance</div>
        </div>
        <div className="stat">
          <div className="stat-value">{fmtEle(profile.totalAscent, u)}</div>
          <div className="stat-label">Climbed</div>
        </div>
      </div>

      <Fitness revision={fitnessRevision} />

      <h2>Badges</h2>
      <div className="badges">
        {badges.map((b) => (
          <div className={profile.badges.includes(b.id) ? 'badge earned' : 'badge'} key={b.id}>
            <b>{b.name}</b>
            <span>{b.description}</span>
          </div>
        ))}
      </div>

      <h2>Rides</h2>
      {error && !pendingRide && (
        <div className="error" role="alert">
          {error}
        </div>
      )}
      <div className="list">
        {rides?.length === 0 && <div className="empty">No rides recorded yet.</div>}
        {rides?.map((r) => (
          <div className="card ride-row" key={r.id}>
            <div>
              <h3>
                {r.routeName} {r.isPb && <span className="tag">PB</span>} {!r.completed && <span className="tag dim">partial</span>}{' '}
                {r.workout && <span className="tag dim">{r.workout}</span>} {r.group && <span className="tag dim">group</span>}
              </h3>
              <div className="muted small">{rideDate(r)}</div>
            </div>
            <div className="readings">
              <span>{fmtDist(r.distanceM, u)}</span>
              <span>{fmtTime(r.durationS)}</span>
              <span>{Math.round(r.avgPower)} W</span>
              <span>↗ {fmtEle(r.ascentM, u)}</span>
            </div>
            <div className="row">
              <UploadButtons ride={r} />
              <button className="ghost" onClick={() => void api.revealFile(r.filePath)}>
                File
              </button>
              <button className="danger" onClick={() => setPendingRide(r)}>
                Delete
              </button>
            </div>
          </div>
        ))}
      </div>
      <dialog
        ref={deleteDialog}
        className="modal ride-delete-dialog"
        aria-labelledby="ride-delete-title"
        aria-describedby="ride-delete-description"
        onCancel={(event) => {
          event.preventDefault()
          cancelDeletion()
        }}
      >
        {pendingRide && (
          <>
            <h2 id="ride-delete-title">Delete ride?</h2>
            <p id="ride-delete-description">
              Remove <strong>{pendingRide.routeName}</strong> ({rideDate(pendingRide)}) from Progress? Saved FIT files and external uploads are kept.
            </p>
            {error && (
              <div className="error" role="alert">
                {error}
              </div>
            )}
            <div className="row wrap">
              <button disabled={deleting} onClick={cancelDeletion}>
                Cancel
              </button>
              <button className="danger" disabled={deleting} onClick={() => void remove()}>
                {deleting ? 'Deleting…' : 'Delete ride'}
              </button>
            </div>
          </>
        )}
      </dialog>
    </div>
  )
}
