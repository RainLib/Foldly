import { useI18n } from './i18n.tsx'
import { localizeDynamic, localizeSource } from './sourceLocale.tsx'
export function editorNoticeText(message: string) {
  const text = message.replace(/^(?:(?:Error|TypeError|AbortError):\s*)+/, '')
  if (/^(?:\d{3}:|Failed to fetch|NetworkError)/.test(text)) return '操作暂未完成，请稍后重试。'
  return text
}

export function ErrorToast({ message, onClose, inline }: { message: string; onClose: () => void; inline?: boolean }) {
  const { locale } = useI18n()
  return <div className={inline ? 'editor-inline-notice' : 'toast error'} role={inline ? 'status' : 'alert'}>
    <span className="toast-message">{localizeDynamic(locale, inline ? editorNoticeText(message) : message)}</span>
    <button className="toast-dismiss" type="button" aria-label={localizeSource(locale, "关闭错误提示")} onClick={onClose}>×</button>
  </div>
}
