import { useState } from 'react'
import { fmtDist } from '../core/fmt'
import { useSettings } from '../state'
import type { RideInit } from '../types'
import { RideCoordinates } from './RideCoordinates'

export function TrajectoryChecks({ checks, step }: { checks: NonNullable<RideInit['trajectoryChecks']>; step: number }): React.JSX.Element {
  const { settings } = useSettings()
  const [index, setIndex] = useState(0)
  const item = checks[index]
  return (
    <details
      className="map-coverage trajectory-checks"
      onKeyDown={(e) => {
        if (e.key === ' ') e.stopPropagation()
      }}
    >
      <summary>Ride line · {checks.length ? `${checks.length} to review` : 'No abrupt shifts detected'}</summary>
      {item ? (
        <>
          <div>
            <button type="button" aria-label="Previous location" disabled={index === 0} onClick={() => setIndex(index - 1)}>
              ‹
            </button>
            <b>
              {fmtDist(item.distance, settings.units, 2)} · {index + 1}/{checks.length}
            </b>
            <button type="button" aria-label="Next location" disabled={index + 1 === checks.length} onClick={() => setIndex(index + 1)}>
              ›
            </button>
          </div>
          <p>
            {item.kind === 'sideShift' ? 'Side shift' : 'Long step'} · {item.metres.toFixed(1)} m over {Number(step.toFixed(1))} m
          </p>
          <RideCoordinates key={index} lat={item.lat} lon={item.lon} />
          <p>Possible manoeuvre or GPS drift. Review only.</p>
        </>
      ) : (
        <p>Checked the displayed rider path for sudden sideways moves and long steps.</p>
      )}
    </details>
  )
}
