// Shared by the standalone paginator and the reference editor's isolated
// typography measurement. The document grid is source layout, never a revision.
export function applyWordGrid(root, layoutPictures = true) {
  const doc = root.ownerDocument || root, view = doc.defaultView;
  if (layoutPictures) restoreWordPictureFlow(root);
  const pixels = value => Number.parseFloat(value) * (value.trim().endsWith('pt') ? 4 / 3 : 1);
  const canvas = doc.createElement('canvas').getContext('2d');
  const fontOf = (style, size = style.fontSize) => `${style.fontStyle} ${style.fontWeight} ${size} ${style.fontFamily}`;
  const roundToTwip = pixels => Math.round(pixels * 15) / 15;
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
      // Measure natural leading at a larger size before converting to twips.
      // A normal line measured at its painted size is rounded to whole
      // pixels, and that error accumulates before each floating anchor.
      const size = Number.parseFloat(style.fontSize);
      const sampleSize = Math.max(size, 1024);
      probe.style.font = fontOf(style, `${sampleSize}px`);
      probe.style.lineHeight = 'normal';
      const height = probe.getBoundingClientRect().height * size / sampleSize || gridFontHeight(style);
      naturalLines.set(font, roundToTwip(height));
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
    const style = wordFontStyle(view, paragraph);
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
        const runStyle = wordFontStyle(view, run);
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
    const leading = roundToTwip(runLineHeight(style, runs.get(paragraph) || '') * multiple);
    setWordLineHeight(paragraph, `${leading}px`);
    for (const [run, text] of runs) {
      if (run === paragraph) continue;
      restoreWordLineHeight(run);
      const line = roundToTwip(runLineHeight(wordFontStyle(view, run), text) * multiple);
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
  if (layoutPictures) applyWordPictures(root);
}

function wordFontStyle(view, element) {
  const style = view.getComputedStyle(element);
  const family = style.fontFamily;
  if (/^["']?Calibri["']?(?=,|$)/i.test(family) && !family.includes('Helvetica Neue')) {
    // Match the macOS WPS metrics when Calibri is missing. Keep the source
    // families first so installed document fonts still take precedence.
    const fallback = family.replace(/,\s*-apple-system(?=,|$)/, ', "Helvetica Neue", -apple-system');
    if (fallback !== family) element.style.fontFamily = fallback;
  }
  return style;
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

const pictureSelector = 'img[data-hcd-source-part="word/document.xml"][data-hcd-drawing-id]';
const wordPictureSpaces = new WeakMap();
const wordTextFlows = new WeakMap();

export function restoreWordPictureFlow(root) {
  const restore = flow => {
    const original = wordTextFlows.get(flow);
    if (original) flow.replaceWith(...original);
  };
  if (root.matches?.('[data-hcd-word-picture-flow]')) restore(root);
  else for (const flow of root.querySelectorAll('[data-hcd-word-picture-flow]')) restore(flow);
}

function applyWordPictures(root, exclusions = [], paginated = false) {
  const px = picturePixels;
  const pageParagraph = paginated && root.matches('p,.hcd-paragraph');
  for (const space of root.querySelectorAll('[data-hcd-word-wrap-space]')) {
    if (!space.closest('.word-picture-live') && space.style.display !== 'none') space.remove();
  }
  const positioned = [];
  for (const image of root.querySelectorAll(pictureSelector)) {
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
    if (!mode || !layout && mode === 'inline') continue;
    const style = image.style;
    for (const property of ['display', 'float', 'clear', 'position', 'left', 'right', 'top', 'z-index',
      'transform', 'margin-left', 'margin-right', 'margin-top', 'margin-bottom']) {
      style.removeProperty(property);
    }
    image.dataset.hcdEffectiveWrap = mode;
    const columnAnchor = data.hcdPositionVRelativeFrom === 'paragraph'
      && ['column', 'margin'].includes(data.hcdPositionHRelativeFrom);
    if (layout?.anchor || columnAnchor) {
      const anchor = layoutAnchoredWordPicture(paragraph, image, { ...layout, wrap: mode }, paragraph, pageParagraph);
      if (anchor) positioned.push(anchor);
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
  if (pageParagraph) {
    const regions = [...exclusions, ...positioned];
    const handled = flowWordPictureText(root, regions);
    if (!handled) for (const anchor of positioned) addPictureSpacer(anchor);
    return positioned;
  }
  return [];
}

// Lay out body paragraphs after they enter their actual page. Earlier anchors
// on that page still wrap text in subsequent paragraphs.
export function layoutWordPagePictures(block, exclusions) {
  restoreWordPictureFlow(block);
  return applyWordPictures(block, exclusions, true);
}

/** Lay out one anchored picture. A transient widget can own the spacer while
 * using the actual paragraph for the positioning reference. */
export function layoutAnchoredWordPicture(paragraph, image, layout, container = paragraph, deferText = false) {
  const style = image.style;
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
  if (container === paragraph) paragraph.style.position = 'relative';
  image.dataset.hcdPicturePositioned = 'true';
  style.display = 'block';
  style.position = 'absolute';
  style.left = `${left}px`;
  style.top = `${y}px`;
  style.zIndex = mode === 'behind' ? '-1' : '1';
  const textDistances = ['Top', 'Right', 'Bottom', 'Left'].map(edge => Math.max(0, distance(edge)));
  if (mode === 'tight' || mode === 'through') {
    // Word applies these modes' top and bottom limits at the contour itself.
    textDistances[0] = 0;
    textDistances[2] = 0;
  }
  wordPictureSpaces.get(image)?.remove();
  if (mode === 'behind' || mode === 'inFront' || y + imageHeight + textDistances[2] <= 0) {
    return;
  }
  const anchor = { paragraph, image, container, mode, side, left, y, width, imageWidth, imageHeight, distances: textDistances };
  if (deferText) return anchor;
  if (paragraph.closest('.hcd-opaque-content') && !paragraph.closest('table')) {
    restoreWordPictureFlow(paragraph);
    if (flowWordPictureText(paragraph, [anchor])) return;
  }
  addPictureSpacer(anchor);
}

function addPictureSpacer(anchor) {
  const { paragraph, image, container, mode, side, left, y, width, imageWidth, imageHeight, distances } = anchor;
  const [topDistance, rightDistance, bottomDistance, leftDistance] = distances;
  const reserveLeft = Math.max(0, Math.min(width, left + imageWidth + rightDistance));
  const reserveRight = Math.max(0, Math.min(width, width - left + leftDistance));
  const fullWidth = mode === 'topAndBottom';
  const floatRight = !fullWidth && (side === 'left' || side !== 'right' && reserveRight < reserveLeft);
  let space = wordPictureSpaces.get(image);
  if (!space) {
    space = paragraph.ownerDocument.createElement('span');
    space.dataset.hcdWordWrapSpace = image.dataset.hcdId || 'true';
    space.setAttribute('aria-hidden', 'true');
    wordPictureSpaces.set(image, space);
  }
  Object.assign(space.style, {
    display: 'block', float: floatRight ? 'right' : 'left', pointerEvents: 'none',
    width: `${fullWidth ? width : floatRight ? reserveRight : reserveLeft}px`,
    height: `${y + imageHeight + bottomDistance}px`, shapeOutside: `inset(${Math.max(0, y - topDistance)}px 0 0 0)`,
  });
  if (space.parentElement !== container) container.prepend(space);
}

function pictureTextSlots(width, lineTop, lineHeight, regions) {
  let slots = [[0, width]];
  for (const { left, right, top, bottom, mode, side } of regions) {
    if (lineTop + lineHeight <= top || lineTop >= bottom) continue;
    const leftOnly = side === 'left' || side === 'largest' && left >= width - right;
    const rightOnly = side === 'right' || side === 'largest' && !leftOnly;
    slots = slots.flatMap(([start, end]) => {
      if (mode === 'topAndBottom') return [];
      return [[start, Math.min(end, rightOnly ? 0 : left)],
        [Math.max(start, leftOnly ? width : right), end]].filter(([a, b]) => b > a + 1);
    });
  }
  return slots;
}

/** Word can place two fragments on one baseline. Use DOM ranges to measure
 * the original styled runs and retain their markup in each rendered fragment. */
function flowWordPictureText(paragraph, exclusions) {
  if (!exclusions.length) return false;
  const doc = paragraph.ownerDocument, css = doc.defaultView.getComputedStyle(paragraph);
  const bounds = paragraph.getBoundingClientRect(), width = paragraph.clientWidth;
  const lineHeight = parseFloat(css.lineHeight) || bounds.height || 0;
  if (!width || !lineHeight || css.direction === 'rtl' || css.writingMode !== 'horizontal-tb') return false;
  const scale = bounds.width / (paragraph.offsetWidth || width) || 1;
  const regions = exclusions.map(({ image, distances, mode, side }) => {
    const box = image.getBoundingClientRect(), [top, right, bottom, left] = distances;
    return { top: (box.top - bounds.top) / scale - top, bottom: (box.bottom - bounds.top) / scale + bottom,
      left: (box.left - bounds.left) / scale - left, right: (box.right - bounds.left) / scale + right, mode, side };
  }).filter(region => region.bottom > 0 && region.top < bounds.height / scale);
  if (!regions.length) return true;

  const outOfFlow = 'img:is([data-hcd-picture-positioned],[data-hcd-picture-dragging]), [data-hcd-word-wrap-space], .word-picture-live';
  const original = [...paragraph.childNodes].filter(node => !node.matches?.(outOfFlow)
    && (node.textContent || !node.querySelector?.(outOfFlow)));
  if (!original.length || original.some(node => node.matches?.('img,br,svg,table') ||
    node.querySelector?.('img,br,svg,table,[data-hcd-tab]'))) return false;
  const text = original.map(node => node.textContent).join('');
  // Explicit lines, tabs and embedded objects keep their normal browser flow.
  if (!text.trim() || /[\r\n\t]/.test(text)) return false;
  const ruler = doc.createElement('span');
  ruler.style.cssText = 'position:absolute;left:0;top:0;width:max-content;visibility:hidden;pointer-events:none;white-space:pre;text-indent:0';
  ruler.append(...original.map(node => node.cloneNode(true))); paragraph.append(ruler);
  const walker = doc.createTreeWalker(ruler, 4), nodes = [], range = doc.createRange();
  let leaf, total = 0;
  while ((leaf = walker.nextNode())) {
    if (!leaf.length) continue;
    nodes.push({ node: leaf, start: total });
    total += leaf.length;
  }
  const placeBoundary = (offset, end) => {
    let low = 0, high = nodes.length - 1;
    while (low < high) {
      const middle = Math.ceil((low + high) / 2);
      if (nodes[middle].start < offset || !end && nodes[middle].start === offset) low = middle;
      else high = middle - 1;
    }
    const { node, start } = nodes[low];
    if (end) range.setEnd(node, offset - start);
    else range.setStart(node, offset - start);
  };
  const words = [...text.matchAll(/[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}]|[^\s\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}]+/gu)];
  const wordEnd = word => words[word].index + words[word][0].length;
  const prepare = (start, stop) => { range.selectNodeContents(ruler); placeBoundary(start, false); placeBoundary(stop, true); };
  const flow = doc.createElement('span'); flow.dataset.hcdWordPictureFlow = 'true';
  flow.style.cssText = 'display:block;white-space:pre;text-indent:0';
  let word = 0, top = 0;
  try {
    for (let line = 0; word < words.length; line++) {
      const row = doc.createElement('span');
      row.style.cssText = `display:block;position:relative;height:${lineHeight}px`;
      const slots = pictureTextSlots(width, top, lineHeight, regions);
      if (!slots.length) {
        const next = Math.min(...regions.map(region => region.bottom).filter(bottom => bottom > top));
        row.style.height = `${next - top}px`;
        top = next;
        flow.append(row);
        continue;
      }
      for (const [left, right] of slots) {
        if (word === words.length) break;
        const start = word ? words[word].index : 0;
        const indent = line === 0 && left === 0 ? parseFloat(css.textIndent) || 0 : 0;
        const available = right - left - indent;
        let low = word - 1, high = words.length - 1;
        while (low < high) {
          const mid = Math.ceil((low + high) / 2);
          prepare(start, wordEnd(mid));
          if (range.getBoundingClientRect().width / scale <= available + 0.1) low = mid;
          else high = mid - 1;
        }
        if (low < word && left <= 0 && right >= width) low = word;
        if (low < word) continue;
        prepare(start, words[low + 1]?.index ?? text.length);
        let content = range.cloneContents();
        for (let ancestor = range.commonAncestorContainer; ancestor !== ruler; ancestor = ancestor.parentNode) {
          if (ancestor.nodeType !== 1) continue;
          const wrapper = ancestor.cloneNode(false); wrapper.append(content); content = wrapper;
        }
        const fragment = doc.createElement('span');
        fragment.style.cssText = `position:absolute;display:block;left:${left + indent}px;top:0;width:${available}px`;
        fragment.append(content); row.append(fragment); word = low + 1;
      }
      flow.append(row);
      top += lineHeight;
    }
  } finally { ruler.remove(); }
  original[0].before(flow);
  for (const node of original) node.remove();
  wordTextFlows.set(flow, original);
  return true;
}
