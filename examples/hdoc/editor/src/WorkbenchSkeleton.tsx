import type { CSSProperties } from 'react'
import './workbench-skeleton.css'

type SkeletonProps = {
  format?: string
  chrome?: boolean
  pageHeight?: number
  theme?: 'light' | 'dark'
  locale?: string
}

const previewKind = (format?: string) =>
  format === 'pptx' ? 'slides'
  : ['xlsx', 'csv', 'tsv'].includes(format || '') ? 'sheet'
  : format === 'excalidraw' ? 'canvas'
  : ['png', 'jpg', 'jpeg', 'webp'].includes(format || '') ? 'image'
  : 'document'

export function WorkbenchSkeleton({ format, chrome, pageHeight, theme, locale = 'zh-CN' }: SkeletonProps) {
  const kind = previewKind(format)
  const label = locale === 'zh-TW' || locale === 'zh-HK' ? '正在載入檔案內容'
    : locale.startsWith('zh') ? '正在加载文件内容' : 'Loading file content'
  return <div className="workbench-skeleton" role="status" aria-label={label}
    data-loading-stage="content" data-kind={kind} data-chrome={chrome || undefined}
    data-loading-theme={theme} data-sized={pageHeight !== undefined || undefined}
    style={pageHeight === undefined ? undefined : { '--loading-page-height': `${pageHeight}px` } as CSSProperties}>
    {chrome && <div className="workbench-skeleton-ribbon" aria-hidden="true">
      <span><i /><i /><i /><i /><i /></span><span><i /><i /><i /><i /><i /><i /></span>
    </div>}
    <div className="workbench-skeleton-stage" aria-hidden="true">
      <section className="workbench-skeleton-paper">
        {kind === 'slides' || kind === 'document' ? <div className="workbench-skeleton-lines">
          <i /><i /><i /><i /><i /><i />
          {kind === 'slides' && <b />}
        </div> : <div className="workbench-skeleton-area" />}
      </section>
    </div>
  </div>
}
