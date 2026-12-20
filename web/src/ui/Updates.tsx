import { useCallback, useEffect, useRef, useState } from 'react'
import { api, errorText } from '../bridge'
import { useStored } from '../state'

type Build = Awaited<ReturnType<typeof api.updates.info>>
type Release = Awaited<ReturnType<typeof api.updates.check>>

export function useUpdates() {
  const [checkOnStartup, setCheckOnStartup] = useStored('check-updates-on-startup', true)
  const [build, setBuild] = useState<Build>()
  const [release, setRelease] = useState<Release>(null)
  const [status, setStatus] = useState('')
  const [dismissed, setDismissed] = useState(false)
  const [busy, setBusy] = useState<'check' | 'install' | null>(null)
  const startupChecked = useRef(false)

  const check = useCallback(async () => {
    setBusy('check')
    setStatus('')
    setRelease(null)
    setDismissed(false)
    try {
      const available = await api.updates.check()
      setRelease(available)
      if (!available) setStatus('VeloPopuli is up to date.')
    } catch (error) {
      setStatus(`Couldn't check for updates. ${errorText(error)}`)
    } finally {
      setBusy(null)
    }
  }, [])

  useEffect(() => {
    void api.updates.info().then(setBuild, (error) => setStatus(errorText(error)))
  }, [])

  useEffect(() => {
    if (!build?.updates || checkOnStartup === undefined || startupChecked.current) return
    startupChecked.current = true
    if (checkOnStartup) void check()
  }, [build, checkOnStartup, check])

  async function install(version: string): Promise<void> {
    setBusy('install')
    setStatus('')
    try {
      await api.updates.install(version)
    } catch (error) {
      setStatus(`Couldn't install the update. ${errorText(error)}`)
      setBusy(null)
    }
  }

  return { build, release, status, busy, dismissed, setDismissed, checkOnStartup, setCheckOnStartup, check, install }
}

type Updates = ReturnType<typeof useUpdates>

export function UpdateOffer({ updates }: { updates: Updates }) {
  const { release, busy, status, install, setDismissed } = updates
  if (!release) return null
  return (
    <div className="notice">
      <strong>VeloPopuli {release.version} is available</strong>
      {release.notes && (
        <details>
          <summary>What's new</summary>
          <p style={{ whiteSpace: 'pre-wrap' }}>{release.notes}</p>
        </details>
      )}
      <p role="status">{busy === 'install' ? 'Downloading and installing the update…' : status}</p>
      <div className="row wrap">
        <button className="primary" disabled={busy !== null} onClick={() => void install(release.version)}>
          Update and restart
        </button>
        <button className="ghost" disabled={busy !== null} onClick={() => setDismissed(true)}>
          Later
        </button>
      </div>
    </div>
  )
}

export function About({ updates }: { updates: Updates }) {
  const { build, release, busy, status, dismissed, checkOnStartup, setCheckOnStartup, check } = updates
  return (
    <section className="card">
      <h2>About</h2>
      {build && (
        <p>
          VeloPopuli {build.version}
          {build.build && ` · Build ${build.build.slice(0, 7)}`}
        </p>
      )}
      {build?.updates ? (
        <>
          <p>
            <label>
              <input
                type="checkbox"
                checked={checkOnStartup ?? false}
                disabled={checkOnStartup === undefined}
                onChange={(e) => setCheckOnStartup(e.target.checked)}
              />
              {' Check for updates at startup'}
            </label>
          </p>
          <button disabled={busy !== null} onClick={() => void check()}>
            {busy === 'check' ? 'Checking…' : 'Check for updates'}
          </button>
          {release && !dismissed ? <UpdateOffer updates={updates} /> : <p role="status">{status}</p>}
        </>
      ) : build ? (
        <p>
          Install a newer version from{' '}
          <button className="ghost" onClick={() => void api.openExternal('https://github.com/ozand/velopopuli/releases')}>
            GitHub Releases
          </button>
          .
        </p>
      ) : (
        <p role="status">{status}</p>
      )}
    </section>
  )
}
