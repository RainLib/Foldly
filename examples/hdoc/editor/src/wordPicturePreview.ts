import { Extension, type Editor } from '@tiptap/core'
import { Plugin, PluginKey } from '@tiptap/pm/state'
import { Decoration, DecorationSet } from '@tiptap/pm/view'
import { applyWordGrid, layoutAnchoredWordPicture, restoreWordPictureFlow } from '../../../../crates/hcd-core/src/docx_layout.js'
import type { WordPictureLayout } from './wordPictureLayout.ts'

const pictureWidget = new PluginKey<DecorationSet>('wordPicturePreview')

export const wordPicturePreview = Extension.create({
  name: 'wordPicturePreview',
  addProseMirrorPlugins() {
    return [new Plugin({
      key: pictureWidget,
      state: {
        init: () => DecorationSet.empty,
        apply: (transaction, pending) => transaction.getMeta(pictureWidget)
          ?? pending.map(transaction.mapping, transaction.doc),
      },
      props: { decorations: state => pictureWidget.getState(state) },
    })]
  },
})

/** A drag changes the displayed paragraph without recording draft content or
 * sending intermediate positions to the collaboration room. */
export function createWordPicturePreview(editor: Editor, source: HTMLImageElement) {
  const view = editor.view
  const sourceParagraph = source.closest('p')
  const sourceSpace = sourceParagraph?.querySelector<HTMLElement>(
    `[data-hcd-word-wrap-space="${CSS.escape(source.dataset.hcdId || '')}"]`,
  )
  const spaceDisplay = sourceSpace?.style.display ?? ''
  const size = { width: source.offsetWidth, height: source.offsetHeight }
  let current: { paragraph: HTMLElement; widget: HTMLElement; image: HTMLImageElement; edge: 'start' | 'end'; inEditor: boolean } | undefined

  function clearPosition() {
    if (!current) return
    const { inEditor, widget, paragraph } = current
    current = undefined
    if (inEditor && !editor.isDestroyed) {
      view.dispatch(view.state.tr.setMeta(pictureWidget, DecorationSet.empty).setMeta('addToHistory', false))
    } else {
      restoreWordPictureFlow(paragraph)
      widget.remove()
      paragraph.ownerDocument.dispatchEvent(new Event('hcd-word-picture-layout'))
    }
  }

  source.dataset.hcdPictureDragging = 'true'
  if (sourceParagraph) restoreWordPictureFlow(sourceParagraph)
  if (sourceSpace) sourceSpace.style.display = 'none'

  return {
    clearPosition,
    show(paragraph: HTMLElement, layout: WordPictureLayout) {
      const edge = layout.anchor?.edge ?? 'start'
      if (current?.paragraph !== paragraph || current.edge !== edge || !current.widget.isConnected) {
        clearPosition()
        const doc = paragraph.ownerDocument
        const image = doc.importNode(source, false)
        image.removeAttribute('data-hcd-id')
        image.removeAttribute('data-hcd-source-part')
        image.removeAttribute('data-hcd-picture-action')
        image.removeAttribute('data-hcd-picture-dragging')
        image.removeAttribute('tabindex')
        image.removeAttribute('role')
        image.alt = ''
        for (const property of ['position', 'display', 'float', 'clear', 'left', 'right', 'top', 'transform', 'z-index',
          'margin-left', 'margin-right', 'margin-top', 'margin-bottom']) image.style.removeProperty(property)
        Object.assign(image.style, { width: `${size.width}px`, height: `${size.height}px`, pointerEvents: 'none' })
        const widget = doc.createElement('span')
        widget.className = 'word-picture-live'
        widget.style.display = 'contents'
        widget.dataset.picturePreview = source.dataset.hcdId || ''
        widget.setAttribute('aria-hidden', 'true')
        widget.append(image)
        const inEditor = doc === view.dom.ownerDocument
        if (inEditor) {
          // The regular paragraphs are owned by ProseMirror. A decoration
          // leaves the document and undo stack untouched.
          const { doc: model } = view.state
          const found = view.posAtDOM(paragraph, 0)
          const position = model.resolve(found)
          const paragraphId = position.parent.attrs.hcdBlockId
          if (!position.depth || paragraphId !== layout.anchor?.paragraphId) return false
          view.dispatch(view.state.tr.setMeta(pictureWidget, DecorationSet.create(model, [
            Decoration.node(position.before(), position.after(), { class: 'word-picture-live-paragraph' }),
            Decoration.widget(edge === 'start' ? position.start() : position.end(), widget, {
              side: edge === 'start' ? -1 : 1,
              ignoreSelection: true,
            }),
          ])).setMeta('addToHistory', false))
        } else if (edge === 'end') paragraph.append(widget)
        else if (paragraph.firstElementChild?.matches('.hcd-list-marker')) paragraph.firstElementChild.after(widget)
        else paragraph.prepend(widget)
        current = { paragraph, widget, image, edge, inEditor }
      }
      if (!current.widget.isConnected) return false
      layoutAnchoredWordPicture(paragraph, current.image, layout, current.widget)
      if (!current.inEditor) paragraph.ownerDocument.dispatchEvent(new Event('hcd-word-picture-layout'))
      return true
    },
    image: () => current?.image,
    dispose() {
      clearPosition()
      if (sourceSpace?.style.display === 'none') sourceSpace.style.display = spaceDisplay
      delete source.dataset.hcdPictureDragging
      if (sourceParagraph?.isConnected) applyWordGrid(sourceParagraph)
      source.ownerDocument.dispatchEvent(new Event('hcd-word-picture-layout'))
    },
  }
}
