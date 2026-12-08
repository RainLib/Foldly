import { WORD_PICTURE_SELECTOR, wordPictureTarget, type WordPictureLayout, type WordPictureTarget } from './wordPictureLayout.ts'
import { createWordPicturePreview } from './wordPicturePreview.ts'
import type { Editor } from '@tiptap/core'

const paragraphSelector = 'p[data-hcd-block-id],h1[data-hcd-block-id],h2[data-hcd-block-id],h3[data-hcd-block-id],h4[data-hcd-block-id],h5[data-hcd-block-id],h6[data-hcd-block-id],p.hcd-paragraph'
const emuPerPixel = 9525

type Point = { x: number; y: number }
type FrameTransform = Point & { scaleX: number; scaleY: number }

function frameTransform(doc: Document): FrameTransform {
  const frame = doc.defaultView?.frameElement as HTMLIFrameElement | null
  if (!frame) return { x: 0, y: 0, scaleX: 1, scaleY: 1 }
  const rect = frame.getBoundingClientRect()
  const parent = frameTransform(frame.ownerDocument)
  const scaleX = rect.width / (frame.offsetWidth || rect.width || 1) || 1
  const scaleY = rect.height / (frame.offsetHeight || rect.height || 1) || 1
  return {
    x: parent.x + (rect.left + frame.clientLeft * scaleX) * parent.scaleX,
    y: parent.y + (rect.top + frame.clientTop * scaleY) * parent.scaleY,
    scaleX: scaleX * parent.scaleX,
    scaleY: scaleY * parent.scaleY,
  }
}

function asScreenPoint(doc: Document, x: number, y: number): Point {
  const frame = frameTransform(doc)
  return { x: frame.x + x * frame.scaleX, y: frame.y + y * frame.scaleY }
}

function screenBox(element: Element) {
  const rect = element.getBoundingClientRect()
  const frame = frameTransform(element.ownerDocument)
  return {
    left: frame.x + rect.left * frame.scaleX, top: frame.y + rect.top * frame.scaleY,
    width: rect.width * frame.scaleX, height: rect.height * frame.scaleY,
  }
}

function dropParagraph(root: HTMLElement, point: Point) {
  let hit = root.ownerDocument.elementFromPoint(point.x, point.y)
  if (!hit || !root.contains(hit)) return null
  while (hit?.tagName === 'IFRAME') {
    const doc: Document | null = (hit as HTMLIFrameElement).contentDocument
    if (!doc) return null
    const frame = frameTransform(doc)
    hit = doc.elementFromPoint((point.x - frame.x) / frame.scaleX, (point.y - frame.y) / frame.scaleY)
  }
  let paragraph = hit?.closest<HTMLElement>(paragraphSelector)
  if (!paragraph && hit) {
    const scope = hit.closest('.hcd-opaque-content') ?? root
    let closest = Number.POSITIVE_INFINITY
    for (const candidate of scope.querySelectorAll<HTMLElement>(paragraphSelector)) {
      const box = screenBox(candidate)
      if (!box.width || !box.height) continue
      const distance = Math.max(box.top - point.y, point.y - box.top - box.height, 0)
      if (distance >= closest) continue
      closest = distance
      paragraph = candidate
    }
  }
  if (!paragraph) return null
  const id = paragraph.dataset.hcdBlockId || paragraph.dataset.hcdId || paragraph.closest<HTMLElement>('.hcd-paragraph-group')?.dataset.hcdId
  return id ? { paragraph, id } : null
}

function inlineEdge(paragraph: HTMLElement, point: Point) {
  const doc = paragraph.ownerDocument
  const frame = frameTransform(doc)
  const range = doc.createRange()
  range.selectNodeContents(paragraph)
  range.collapse(true)
  const start = range.getBoundingClientRect()
  range.selectNodeContents(paragraph)
  range.collapse(false)
  const end = range.getBoundingClientRect()
  const rect = paragraph.getBoundingClientRect()
  const atStart = start.height ? start : rect
  const atEnd = end.height ? end : rect
  const distance = (box: DOMRect) => Math.hypot(point.x - (frame.x + box.left * frame.scaleX), (point.y - (frame.y + (box.top + box.height / 2) * frame.scaleY)) * 3)
  const edge = distance(atStart) <= distance(atEnd) ? 'start' : 'end'
  const marker = edge === 'start' ? atStart : atEnd
  return {
    edge: edge as 'start' | 'end',
    marker: { left: frame.x + marker.left * frame.scaleX, top: frame.y + marker.top * frame.scaleY, height: Math.max(14, marker.height * frame.scaleY) },
  }
}

export function bindWordPictureDrag(
  content: HTMLElement,
  tiptap: Editor,
  editable: () => boolean,
  save: (target: WordPictureTarget, layout: WordPictureLayout) => Promise<void>,
) {
  const editor = tiptap.view.dom
  const doc = content.ownerDocument
  const host = editor.ownerDocument
  const lifecycle = new AbortController()
  let drag: {
    pointerId: number; control: HTMLElement; start: Point; box: ReturnType<typeof screenBox>
    image: HTMLImageElement; target: WordPictureTarget; preview?: HTMLDivElement; caret?: HTMLDivElement
    placement?: ReturnType<typeof createWordPicturePreview>; point?: Point; painted?: Point; frame?: number
    layout?: WordPictureLayout | null
  } | null = null
  let swallowClick = false

  function finish(keepPreview = false) {
    if (!drag) return
    const { control, pointerId, preview, caret, placement, frame } = drag
    drag = null
    if (frame !== undefined) cancelAnimationFrame(frame)
    if (control.hasPointerCapture(pointerId)) control.releasePointerCapture(pointerId)
    if (!keepPreview) {
      preview?.remove()
      placement?.dispose()
      delete editor.dataset.wordPictureMoving
    }
    caret?.remove()
  }

  function pointerDown(event: PointerEvent) {
    if (!editable() || drag || !event.isPrimary || event.button !== 0) return
    const control = (event.target as Element | null)?.closest<HTMLElement>('[data-hcd-picture-action], [data-hcd-picture-grip]')
    if (!control || !content.contains(control)) return
    const grip = control.dataset.hcdPictureGrip
    const image = grip ? content.querySelector<HTMLImageElement>(`img[data-hcd-id="${CSS.escape(grip)}"]`) : control as HTMLImageElement
    const target = image && wordPictureTarget(image)
    if (!image || !target?.currentWrap && !target?.savedLayout) return
    const box = screenBox(image)
    if (!(box.width > 0 && box.height > 0)) return
    swallowClick = false
    drag = { pointerId: event.pointerId, control, start: asScreenPoint(doc, event.clientX, event.clientY), box, image, target }
    control.setPointerCapture(event.pointerId)
    event.preventDefault()
  }

  function motion(point: Point) {
    if (!drag) return null
    const dx = point.x - drag.start.x, dy = point.y - drag.start.y
    if (!drag.preview && Math.hypot(dx, dy) < 5) return null
    if (!drag.preview) {
      swallowClick = true
      editor.dataset.wordPictureMoving = 'true'
      drag.placement = createWordPicturePreview(tiptap, drag.image)
      drag.preview = host.createElement('div')
      drag.preview.className = 'word-picture-drag-preview'
      drag.preview.setAttribute('aria-hidden', 'true')
      const picture = host.createElement('img')
      picture.src = drag.target.source
      picture.alt = ''
      drag.preview.append(picture)
      Object.assign(drag.preview.style, { width: `${drag.box.width}px`, height: `${drag.box.height}px` })
      host.body.append(drag.preview)
    }
    const left = drag.box.left + dx, top = drag.box.top + dy
    Object.assign(drag.preview.style, { left: `${left}px`, top: `${top}px` })
    const wrap = drag.target.savedLayout?.wrap ?? drag.target.currentWrap!
    // The visible top of a floating image is anchored to the paragraph at
    // its landing point, so moving between pages follows the text flow.
    const dropAt = wrap === 'inline' ? point : { x: point.x, y: top + 3 }
    const pointedParagraph = dropParagraph(editor, point)
    const to = pointedParagraph && (dropParagraph(editor, dropAt) ?? pointedParagraph)
    drag.preview.dataset.validDrop = String(!!to)
    if (!to) {
      drag.placement?.clearPosition()
      drag.preview.style.visibility = ''
      drag.caret?.remove()
      drag.caret = undefined
      return null
    }
    if (wrap === 'inline') {
      const { edge, marker } = inlineEdge(to.paragraph, point)
      if (!drag.caret) {
        drag.caret = host.createElement('div')
        drag.caret.className = 'word-picture-drop-caret'
        drag.caret.setAttribute('aria-hidden', 'true')
        host.body.append(drag.caret)
      }
      Object.assign(drag.caret.style, { left: `${marker.left}px`, top: `${marker.top}px`, height: `${marker.height}px` })
      const layout = { wrap, anchor: { paragraphId: to.id, edge } } satisfies WordPictureLayout
      drag.preview.style.visibility = drag.placement?.show(to.paragraph, layout) ? 'hidden' : ''
      return layout
    }
    const box = screenBox(to.paragraph)
    const scale = box.width / (to.paragraph.offsetWidth || box.width) || 1
    const indent = parseFloat(to.paragraph.ownerDocument.defaultView!.getComputedStyle(to.paragraph).marginLeft) || 0
    const toEmu = (value: number) => Math.round(Math.max(-25_400_000, Math.min(25_400_000, value * emuPerPixel)))
    const { horizontalAlignment: _alignment, ...prior } = drag.target.savedLayout ?? { wrap }
    const layout = {
      ...prior, wrap,
      horizontalOffsetEmu: toEmu((left - box.left) / scale + indent),
      verticalOffsetEmu: toEmu((top - box.top) / scale),
      anchor: { paragraphId: to.id, edge: 'start' },
    } satisfies WordPictureLayout
    drag.preview.style.visibility = drag.placement?.show(to.paragraph, layout) ? 'hidden' : ''
    return layout
  }

  function pointerMove(event: PointerEvent) {
    const now = drag
    if (!now || now.pointerId !== event.pointerId) return
    now.point = asScreenPoint(event.currentTarget as Document, event.clientX, event.clientY)
    if (now.frame === undefined) now.frame = requestAnimationFrame(() => {
      now.frame = undefined
      now.painted = now.point
      if (drag === now && now.point) now.layout = motion(now.point)
    })
    event.preventDefault()
  }

  function pointerUp(event: PointerEvent) {
    if (!drag || drag.pointerId !== event.pointerId) return
    const point = asScreenPoint(event.currentTarget as Document, event.clientX, event.clientY)
    const layout = drag.painted?.x === point.x && drag.painted.y === point.y ? drag.layout : motion(point)
    const { target, preview, caret, placement } = drag
    if (!preview || !layout || !editable()) {
      finish()
      return
    }
    if (layout.wrap === 'inline' && caret) {
      preview.style.left = caret.style.left
      preview.style.top = caret.style.top
    }
    finish(true)
    preview.dataset.pendingDrop = 'true'
    const origin = screenBox(editor)
    const left = parseFloat(preview.style.left), top = parseFloat(preview.style.top)
    const reposition = () => {
      const current = screenBox(editor)
      preview.style.left = `${left + current.left - origin.left}px`
      preview.style.top = `${top + current.top - origin.top}px`
      preview.style.visibility = placement?.image()?.isConnected ? 'hidden' : ''
    }
    const observer = new MutationObserver(reposition)
    let timeout: ReturnType<typeof setTimeout> | undefined
    const cleanup = () => {
      clearTimeout(timeout)
      observer.disconnect()
      host.removeEventListener('scroll', reposition, true)
      host.removeEventListener('hcd-word-picture-rendered', painted)
      placement?.dispose()
      delete editor.dataset.wordPictureMoving
      preview.remove()
    }
    const painted = (event: Event) => {
      const { nodeId, visualHash } = (event as CustomEvent<WordPictureTarget>).detail
      if (nodeId === target.nodeId && visualHash !== target.visualHash) cleanup()
    }
    // Keep the reflowed paragraph visible until its saved revision arrives.
    // Only use the floating image if reconciliation replaces its paragraph.
    observer.observe(editor, { childList: true, subtree: true })
    const paintedImage = placement?.image()
    if (paintedImage && paintedImage.ownerDocument !== host) {
      observer.observe(paintedImage.ownerDocument.body, { childList: true, subtree: true })
    }
    host.addEventListener('scroll', reposition, true)
    host.addEventListener('hcd-word-picture-rendered', painted)
    void save(target, layout).then(() => {
      if (preview.isConnected) timeout = setTimeout(cleanup, 12000)
    }, cleanup)
  }

  const options = { signal: lifecycle.signal, capture: true }
  doc.addEventListener('pointerdown', pointerDown, options)
  for (const owner of new Set([doc, host])) {
    owner.addEventListener('pointermove', pointerMove, options)
    owner.addEventListener('pointerup', pointerUp, options)
    owner.addEventListener('pointercancel', () => finish(), options)
    owner.addEventListener('lostpointercapture', () => finish(), options)
    owner.addEventListener('keydown', event => { if (event.key === 'Escape' && drag) finish() }, options)
    owner.addEventListener('click', event => {
      if (!swallowClick) return
      swallowClick = false
      event.preventDefault()
      event.stopImmediatePropagation()
    }, options)
    owner.addEventListener('pointerdown', event => {
      if (swallowClick && !drag) swallowClick = false
    }, options)
  }
  return () => { finish(); lifecycle.abort() }
}

export function updateWordPictureGrips(content: HTMLElement, label: string) {
  content.querySelectorAll('[data-hcd-picture-grip]').forEach(grip => grip.remove())
  const bounds = content.getBoundingClientRect()
  for (const image of content.querySelectorAll<HTMLImageElement>(`${WORD_PICTURE_SELECTOR}[data-hcd-picture-action][data-hcd-effective-wrap="behind"]`)) {
    const rect = image.getBoundingClientRect()
    if (!image.dataset.hcdId || !rect.width) continue
    const grip = content.ownerDocument.createElement('button')
    grip.type = 'button'
    grip.dataset.hcdPictureGrip = image.dataset.hcdId
    grip.setAttribute('aria-label', image.alt ? `${label} · ${image.alt}` : label)
    grip.title = label
    grip.textContent = '↔'
    grip.style.left = `${Math.max(0, rect.left - bounds.left + 3)}px`
    grip.style.top = `${Math.max(0, rect.top - bounds.top + 3)}px`
    content.append(grip)
  }
}
