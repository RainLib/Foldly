import { useRef, useState, type PointerEvent } from 'react'
import type { PptxGeometry } from './FixedViewer'

const emuPerPixel = 9_525
const dragThreshold = 4
type Point = { x: number; y: number }
type Drag = { pointerId: number; client: Point; start: Point; drawing: boolean }

function fitAxis(start: number, length: number, minimum: number, limit: number) {
  const size = Math.min(limit, Math.max(length, minimum * emuPerPixel))
  return { start: Math.min(start, limit - size), size }
}

export function PptxTextPlacement({ widthEmu, heightEmu, label, onPlace }: {
  widthEmu: number
  heightEmu: number
  label: string
  onPlace: (geometry: PptxGeometry) => void
}) {
  const drag = useRef<Drag | null>(null)
  const [preview, setPreview] = useState<PptxGeometry | null>(null)

  function slidePoint(event: PointerEvent<HTMLButtonElement>): Point {
    const rect = event.currentTarget.getBoundingClientRect()
    const toEmu = (offset: number, length: number, extent: number) =>
      Math.round(extent * Math.min(1, Math.max(0, offset / length)))
    return {
      x: toEmu(event.clientX - rect.left, rect.width, widthEmu),
      y: toEmu(event.clientY - rect.top, rect.height, heightEmu),
    }
  }

  function defaultBox(point: Point): PptxGeometry {
    const x = fitAxis(point.x, Math.min(260 * emuPerPixel, widthEmu - point.x), 80, widthEmu)
    const y = fitAxis(point.y, Math.min(42 * emuPerPixel, heightEmu - point.y), 30, heightEmu)
    return { xEmu: x.start, yEmu: y.start, widthEmu: x.size, heightEmu: y.size }
  }

  function drawnBox(current: Drag, event: PointerEvent<HTMLButtonElement>): PptxGeometry | null {
    current.drawing ||= Math.hypot(event.clientX - current.client.x, event.clientY - current.client.y) >= dragThreshold
    if (!current.drawing) return null
    const end = slidePoint(event)
    const x = fitAxis(Math.min(current.start.x, end.x), Math.abs(end.x - current.start.x), 30, widthEmu)
    const y = fitAxis(Math.min(current.start.y, end.y), Math.abs(end.y - current.start.y), 30, heightEmu)
    return { xEmu: x.start, yEmu: y.start, widthEmu: x.size, heightEmu: y.size }
  }

  function begin(event: PointerEvent<HTMLButtonElement>) {
    if (drag.current || !event.isPrimary || event.button !== 0) return
    event.preventDefault()
    event.currentTarget.setPointerCapture(event.pointerId)
    drag.current = {
      pointerId: event.pointerId,
      client: { x: event.clientX, y: event.clientY },
      start: slidePoint(event),
      drawing: false,
    }
  }

  function move(event: PointerEvent<HTMLButtonElement>) {
    const current = drag.current
    if (current?.pointerId === event.pointerId) setPreview(drawnBox(current, event))
  }

  function cancel(event: PointerEvent<HTMLButtonElement>) {
    if (drag.current?.pointerId !== event.pointerId) return
    drag.current = null
    setPreview(null)
  }

  function finish(event: PointerEvent<HTMLButtonElement>) {
    const current = drag.current
    if (current?.pointerId !== event.pointerId) return
    const geometry = drawnBox(current, event) ?? defaultBox(current.start)
    cancel(event)
    onPlace(geometry)
  }

  return <button type="button" className="fixed-placement-layer pptx-text-placement" aria-label={label}
    style={{ height: heightEmu / emuPerPixel }}
    onPointerDown={begin} onPointerMove={move} onPointerUp={finish}
    onPointerCancel={cancel} onLostPointerCapture={cancel}
    onClick={event => {
      if (event.detail === 0) onPlace(defaultBox({ x: Math.round(widthEmu / 2), y: Math.round(heightEmu / 2) }))
    }}>
    {preview && <span aria-hidden="true" className="pptx-placement-preview" style={{
      left: `${preview.xEmu / widthEmu * 100}%`,
      top: `${preview.yEmu / heightEmu * 100}%`,
      width: `${preview.widthEmu / widthEmu * 100}%`,
      height: `${preview.heightEmu / heightEmu * 100}%`,
    }} />}
  </button>
}
