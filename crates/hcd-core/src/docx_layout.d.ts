/** Apply source Word line-grid spacing to a derived DOM, without editing content. */
export function applyWordGrid(root: Document | Element, layoutPictures?: boolean): void
export function restoreWordPictureFlow(root: Document | Element): void
export function layoutAnchoredWordPicture(paragraph: HTMLElement, image: HTMLImageElement, layout: {
  wrap: string
  horizontalAlignment?: string
  horizontalOffsetEmu?: number
  verticalOffsetEmu?: number
  wrapSide?: string
  textDistanceEmu?: number
}, container?: HTMLElement): void
