// Shared by the standalone paginator and the reference editor's isolated
// typography measurement. The document grid is source layout, never a revision.
export function applyWordGrid(root) {
  const doc = root.ownerDocument || root, view = doc.defaultView;
  applyWordPictures(root);
  const pixels = value => Number.parseFloat(value) * (value.trim().endsWith('pt') ? 4 / 3 : 1);
  const canvas = doc.createElement('canvas').getContext('2d');
  const fontOf = style => `${style.fontStyle} ${style.fontWeight} ${style.fontSize} ${style.fontFamily}`;
  const gridMetrics = new Map(), naturalLines = new Map();
  const gridFontHeight = style => {
    const font = fontOf(style);
    if (!gridMetrics.has(font)) {
      canvas.font = font;
      const measured = canvas.measureText('国Ag');
      gridMetrics.set(font, measured.fontBoundingBoxAscent + measured.fontBoundingBoxDescent || Number.parseFloat(style.fontSize) || 0);
    }
    return gridMetrics.get(font);
  };
  const probe = doc.createElement('div');
  probe.style.cssText = 'position:absolute;top:0;left:0;visibility:hidden;white-space:nowrap;pointer-events:none';
  probe.textContent = 'Ag';
  doc.body.append(probe);
  const runLineHeight = (style, text) => {
    const font = fontOf(style);
    if (!naturalLines.has(font)) {
      probe.style.font = font;
      probe.style.lineHeight = 'normal';
      naturalLines.set(font, probe.getBoundingClientRect().height || gridFontHeight(style));
    }
    const natural = naturalLines.get(font);
    if (!/[^\x00-\x7F]/.test(text)) return natural;
    // Use glyph extents for text that needs fallback fonts. Their full CSS
    // line boxes can add leading even when only one fallback glyph is used.
    canvas.font = font;
    const glyphs = canvas.measureText(text);
    return Math.max(natural, glyphs.actualBoundingBoxAscent + glyphs.actualBoundingBoxDescent);
  };

  for (const paragraph of root.querySelectorAll('.hcd-paragraph')) {
    restoreWordLineHeight(paragraph);
    const style = view.getComputedStyle(paragraph);
    const pitch = pixels(style.getPropertyValue('--hcd-grid-line-pitch'));
    const snap = style.getPropertyValue('--hcd-snap-grid').trim();
    const rule = style.getPropertyValue('--hcd-line-rule').trim();
    delete paragraph.dataset.hcdGridLine;
    if (rule === 'exact') continue;

    // Word table cells use their own line layout unless explicitly snapped.
    const grid = pitch > 0 && snap !== '0' && (!paragraph.closest('table') || snap === '1');
    if (grid) {
      let natural = Math.max(gridFontHeight(style), Number.parseFloat(style.lineHeight) || 0);
      for (const run of paragraph.querySelectorAll('span,a')) {
        restoreWordLineHeight(run);
        if (run.closest('.hcd-list-marker')) continue;
        const runStyle = view.getComputedStyle(run);
        if (runStyle.display !== 'none') natural = Math.max(natural, gridFontHeight(runStyle));
        // A tall run must not inherit the full grid leading on top of the
        // paragraph strut at each paragraph boundary.
        setWordLineHeight(run, 'normal');
      }
      const line = Math.max(1, Math.ceil((natural - 0.01) / pitch)) * pitch;
      setWordLineHeight(paragraph, `${line}px`);
      paragraph.dataset.hcdGridLine = String(line);
      continue;
    }
    if (rule === 'atLeast') continue;

    const multiple = wordLineMultiple(paragraph, style, rule);
    if (!(multiple > 0) || !Number.isFinite(multiple)) continue;
    const runs = new Map();
    const walker = doc.createTreeWalker(paragraph, 4);
    let leaf;
    while ((leaf = walker.nextNode())) {
      const run = leaf.parentElement;
      if (!leaf.length || run.closest('.hcd-list-marker')) continue;
      runs.set(run, (runs.get(run) || '') + leaf.data);
    }
    const leading = runLineHeight(style, runs.get(paragraph) || '') * multiple;
    setWordLineHeight(paragraph, `${leading}px`);
    for (const [run, text] of runs) {
      if (run === paragraph) continue;
      restoreWordLineHeight(run);
      const line = runLineHeight(view.getComputedStyle(run), text) * multiple;
      if (line !== leading) setWordLineHeight(run, `${line}px`);
    }
  }
  probe.remove();

  // Height on a CSS table row participates as a minimum. Chromium can
  // ignore min-height here, squeezing rows before the table is split.
  for (const row of root.querySelectorAll('.hcd-table tr')) {
    const style = view.getComputedStyle(row);
    if (Number.parseFloat(style.minHeight) > Number.parseFloat(style.height)) {
      row.style.height = style.minHeight;
    }
  }
}

function wordLineMultiple(paragraph, style, rule) {
  // OOXML automatic spacing scales a font's single line. A CSS unitless
  // line-height scales the nominal font size instead.
  const value = paragraph.computedStyleMap?.().get('line-height');
  if (value?.unit === 'number') return value.value;
  if (style.lineHeight === 'normal') return 1;
  return rule === 'auto' ? Number.parseFloat(style.lineHeight) / Number.parseFloat(style.fontSize) : 0;
}

const wordLineHeights = new WeakMap();
function setWordLineHeight(element, height) {
  const original = element.style.lineHeight;
  if (original === height) return;
  element.style.lineHeight = height;
  wordLineHeights.set(element, {original, applied: element.style.lineHeight});
}

function restoreWordLineHeight(element) {
  const previous = wordLineHeights.get(element);
  if (previous && previous.applied === element.style.lineHeight) {
    element.style.lineHeight = previous.original;
  }
  wordLineHeights.delete(element);
}

const picturePixels = value => {
  const emu = Number(value);
  return Number.isFinite(emu) ? Math.max(-25_400_000, Math.min(25_400_000, emu)) / 9525 : 0;
};

function applyWordPictures(root) {
  const px = picturePixels;
  root.querySelectorAll('[data-hcd-word-wrap-space]').forEach(space => {
    if (!space.closest('.word-picture-live') && space.style.display !== 'none') space.remove();
  });
  for (const image of root.querySelectorAll('img[data-hcd-source-part="word/document.xml"][data-hcd-drawing-id]')) {
    const data = image.dataset;
    if (data.hcdPictureDragging) continue;
    let layout;
    try { layout = data.hcdDocxPictureLayout ? JSON.parse(data.hcdDocxPictureLayout) : null; }
    catch { continue; }
    const paragraph = image.closest('p,.hcd-paragraph');
    if (!paragraph) continue;
    const nativeMode = data.hcdDrawingLayout === 'inline' ? 'inline'
      : data.hcdWrap === 'top-and-bottom' ? 'topAndBottom'
      : data.hcdWrap === 'square' ? 'square'
      : data.hcdWrap === 'tight' || data.hcdWrap === 'through' ? data.hcdWrap
      : data.hcdWrap === 'none' ? data.hcdBehindDocument === 'true' ? 'behind' : 'inFront'
      : null;
    const mode = layout?.wrap || nativeMode;
    delete data.hcdPicturePositioned;
    if (!mode || !layout && ['inline', 'tight', 'through'].includes(mode)) continue;
    const style = image.style;
    for (const property of ['display', 'float', 'clear', 'position', 'left', 'right', 'top', 'z-index',
      'transform', 'margin-left', 'margin-right', 'margin-top', 'margin-bottom']) {
      style.removeProperty(property);
    }
    image.dataset.hcdEffectiveWrap = mode;
    if (layout?.anchor) {
      layoutAnchoredWordPicture(paragraph, image, layout);
      continue;
    }
    if (mode === 'inline') {
      style.display = 'inline-block';
      style.verticalAlign = 'middle';
      continue;
    }
    const align = layout?.horizontalAlignment
      || (layout?.horizontalOffsetEmu == null ? data.hcdPositionHAlign : null);
    const x = px(layout?.horizontalOffsetEmu ?? data.hcdPositionHOffsetEmu ?? data.hcdSimpleXEmu);
    const y = px(layout?.verticalOffsetEmu ?? data.hcdPositionVOffsetEmu ?? data.hcdSimpleYEmu);
    const side = layout?.wrapSide || data.hcdWrapSide;
    const distance = edge => px(layout?.textDistanceEmu ?? data[`hcdDistance${edge}Emu`]);
    if (mode === 'behind' || mode === 'inFront') {
      paragraph.style.position = 'relative';
      paragraph.style.isolation = 'isolate';
      style.position = 'absolute';
      style.top = `${y}px`;
      style.zIndex = mode === 'behind' ? '-1' : '1';
      if (align === 'right') style.right = '0';
      else if (align === 'center') {
        style.left = '50%';
        style.transform = 'translateX(-50%)';
      } else style.left = `${align === 'left' ? 0 : x}px`;
      continue;
    }
    style.display = 'block';
    style.marginTop = `${Math.max(0, y + distance('Top'))}px`;
    style.marginBottom = `${distance('Bottom')}px`;
    if (mode === 'topAndBottom') {
      style.clear = 'both';
      style.marginLeft = align === 'right' || align === 'center' ? 'auto' : `${Math.max(0, x + distance('Left'))}px`;
      style.marginRight = align === 'center' ? 'auto' : `${distance('Right')}px`;
    } else {
      const right = align === 'right' || !align && side === 'left';
      style.cssFloat = right ? 'right' : 'left';
      style.marginLeft = align === 'center'
        ? `max(0px,calc(50% - ${px(data.hcdWidthEmu) / 2}px))`
        : `${Math.max(0, (right || align === 'left' ? 0 : x) + distance('Left'))}px`;
      style.marginRight = `${distance('Right')}px`;
    }
  }
}

const wordPictureSpaces = new WeakMap();

/** Lay out one anchored picture. A transient widget can own the spacer while
 * using the actual paragraph for the positioning reference. */
export function layoutAnchoredWordPicture(paragraph, image, layout, container = paragraph) {
  const style = image.style;
  let space = wordPictureSpaces.get(image);
  const mode = layout.wrap;
  if (mode === 'inline') {
    style.display = 'inline-block';
    style.verticalAlign = 'baseline';
    return;
  }
  const data = image.dataset;
  const align = layout.horizontalAlignment || (layout.horizontalOffsetEmu == null ? data.hcdPositionHAlign : null);
  const x = picturePixels(layout.horizontalOffsetEmu ?? data.hcdPositionHOffsetEmu ?? data.hcdSimpleXEmu);
  const y = picturePixels(layout.verticalOffsetEmu ?? data.hcdPositionVOffsetEmu ?? data.hcdSimpleYEmu);
  const side = layout.wrapSide || data.hcdWrapSide;
  const distance = edge => picturePixels(layout.textDistanceEmu ?? data[`hcdDistance${edge}Emu`]);
  const width = paragraph.clientWidth;
  const imageWidth = image.offsetWidth || Number(image.dataset.hcdWidthEmu) / 9525 || 0;
  const imageHeight = image.offsetHeight || Number(image.dataset.hcdHeightEmu) / 9525 || 0;
  const indent = parseFloat(paragraph.ownerDocument.defaultView.getComputedStyle(paragraph).marginLeft) || 0;
  const left = align === 'right' ? width - imageWidth : align === 'center' ? (width - imageWidth) / 2
    : (align === 'left' ? 0 : x) - indent;
  if (container === paragraph) {
    paragraph.style.position = 'relative';
    paragraph.style.isolation = 'isolate';
  }
  image.dataset.hcdPicturePositioned = 'true';
  style.display = 'block';
  style.position = 'absolute';
  style.left = `${left}px`;
  style.top = `${y}px`;
  style.zIndex = mode === 'behind' ? '-1' : '1';
  const bottom = y + imageHeight + distance('Bottom');
  if (mode === 'behind' || mode === 'inFront' || bottom <= 0) {
    space?.remove();
    return;
  }
  const reserveLeft = Math.max(0, Math.min(width, left + imageWidth + distance('Right')));
  const reserveRight = Math.max(0, Math.min(width, width - left + distance('Left')));
  const fullWidth = mode === 'topAndBottom';
  // The floating spacer keeps the image at its actual anchor coordinate.
  // One CSS line box can use one side of a float, so the longer available
  // line is used when a native mode permits text on both sides.
  const floatRight = !fullWidth && (side === 'left' || side !== 'right' && reserveRight < reserveLeft);
  if (!space) {
    space = paragraph.ownerDocument.createElement('span');
    space.dataset.hcdWordWrapSpace = data.hcdId || 'true';
    space.setAttribute('aria-hidden', 'true');
    wordPictureSpaces.set(image, space);
  }
  Object.assign(space.style, {
    display: 'block', float: floatRight ? 'right' : 'left', pointerEvents: 'none',
    width: `${fullWidth ? width : floatRight ? reserveRight : reserveLeft}px`,
    height: `${bottom}px`, shapeOutside: `inset(${Math.max(0, y - distance('Top'))}px 0 0 0)`,
  });
  if (space.parentElement !== container) container.prepend(space);
}
