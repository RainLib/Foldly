(() => {
  const sections = Array.from(document.body.querySelectorAll(':scope > .hcd-slide'))
  const slides = []
  for (const section of sections) {
    if (section.hasAttribute('data-hcd-print-continuation')) {
      const slide = slides.at(-1)
      if (!slide || slide.dataset.hcdSourcePart !== section.dataset.hcdSourcePart) return
      while (section.firstChild) slide.append(section.firstChild)
      section.remove()
    } else {
      slides.push(section)
    }
  }
  if (slides.length === 0) return
  const width = Number.parseFloat(slides[0].style.width)
  const height = Number.parseFloat(slides[0].style.height)
  if (!Number.isFinite(width) || !Number.isFinite(height) || width <= 0 || height <= 0) return

  // Uniform group scaling changes the text frame rather than the font size.
  const groupScales = new Map()
  for (const paragraph of document.querySelectorAll('.hcd-slide-group .hcd-slide-text')) {
    let scale = 1
    for (let group = paragraph.closest('.hcd-slide-group'); group; group = group.parentElement?.closest('.hcd-slide-group')) {
      if (!groupScales.has(group)) {
        const matrix = new DOMMatrix(group.style.transform || undefined)
        const x = Math.hypot(matrix.a, matrix.b)
        const y = Math.hypot(matrix.c, matrix.d)
        groupScales.set(group, x > 0 && Math.abs(x - y) <= Math.max(x, y) * 0.0001 ? x : 1)
      }
      scale *= groupScales.get(group)
    }
    if (Number.isFinite(scale) && scale > 0 && Math.abs(scale - 1) >= 0.0001) {
      paragraph.style.zoom = String(1 / scale)
    }
  }

  const css = document.createElement('style')
  css.textContent = `
    @page { size: ${width}px ${height}px; margin: 0 }
    html, body { margin: 0 !important; padding: 0 !important; box-shadow: none !important; width: auto !important; min-width: 0 !important; max-width: none !important; background: white; print-color-adjust: exact; -webkit-print-color-adjust: exact }
    body > .hcd-slide { break-inside: avoid; break-after: page }
    body > .hcd-slide:last-of-type { break-after: auto }
  `
  document.head.append(css)
  document.body.dataset.hcdPrintPageCount = String(slides.length)
})()
