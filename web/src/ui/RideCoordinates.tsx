import { useEffect, useRef, useState } from 'react'

type CopyStatus = 'copied' | 'selected'

export function RideCoordinates({ lat, lon }: { lat: number; lon: number }): React.JSX.Element {
  const coordinates = `${lat.toFixed(6)}, ${lon.toFixed(6)}`
  const field = useRef<HTMLInputElement>(null)
  const [status, setStatus] = useState<CopyStatus | null>(null)

  useEffect(() => {
    if (!status) return
    const reset = setTimeout(() => setStatus(null), 3000)
    return () => clearTimeout(reset)
  }, [status])

  async function copy(): Promise<void> {
    try {
      await navigator.clipboard.writeText(coordinates)
      setStatus('copied')
    } catch {
      field.current?.focus()
      field.current?.select()
      setStatus('selected')
    }
  }

  return (
    <div className="ride-coordinates">
      <input ref={field} aria-label="Latitude and longitude" value={coordinates} readOnly onFocus={(event) => event.currentTarget.select()} />
      <button
        type="button"
        aria-label="Copy coordinates"
        onClick={() => void copy()}
        onKeyDown={(event) => {
          if (event.key === ' ') event.stopPropagation()
        }}
      >
        {status === 'copied' ? 'Copied' : status === 'selected' ? 'Selected' : 'Copy'}
      </button>
      <span className="ride-coordinates-status" role="status">
        {status === 'copied' ? 'Coordinates copied' : status === 'selected' ? 'Coordinates selected. Copy them using your keyboard.' : ''}
      </span>
    </div>
  )
}
