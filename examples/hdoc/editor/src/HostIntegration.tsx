import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from 'react'
import { CloudUpload, LoaderCircle } from 'lucide-react'
import { api, type Session } from './api.ts'
import { LocalText } from './sourceLocale.tsx'
import { forgetPublication, publicationKey, readPublication, rememberPublication, submitPublication, useAutomaticPublication,
  type PublicationAttempt, type PublicationResult } from './hostPublication.ts'
import './host-integration.css'

type HostStatus = {
  externalFileId: string; fileName: string; importBaseVersion: string; externalVersion: string
  revision: number; lastPublishedRevision: number | null; pending: boolean
  operations: string[]; exportFormats: string[]; sessionExpiresAt: number
  pendingPublication?: PublicationAttempt | null
}
const HostContext = createContext<{ status: HostStatus | null; refresh: () => Promise<void>; permits: (operation: string) => boolean; syncNotice: string }>({
  status: null, refresh: async () => {}, permits: () => true, syncNotice: '',
})
export const useHostPolicy = () => useContext(HostContext)
export const permits = (session: Session, operation: string) => !session.hostIntegration || !!session.operations?.includes(operation)

/** A failed policy check freezes remote editing while keeping mounted drafts. */
export function HostIntegrationBoundary({ session, children }: { session: Session; children: (effective: Session) => ReactNode }) {
  const [status, setStatus] = useState<HostStatus | null>(null)
  const [error, setError] = useState('')
  const refresh = useCallback(async () => {
    if (!session.hostIntegration) return
    try {
      const value = await (await api(session, '/integration', { signal: AbortSignal.timeout(15_000) })).json() as HostStatus
      setStatus(previous => JSON.stringify(previous) === JSON.stringify(value) ? previous : value)
      setError('')
    } catch (cause) { setError(String(cause)); throw cause }
  }, [session])
  useEffect(() => {
    if (!session.hostIntegration) return
    let active = true, timer: ReturnType<typeof setTimeout>
    const poll = async () => {
      try { await refresh() } catch { /* Preserve drafts and freeze editing. */ }
      if (active) timer = setTimeout(() => void poll(), 15_000)
    }
    void poll()
    return () => { active = false; clearTimeout(timer) }
  }, [refresh, session.hostIntegration])
  const operations = error ? [] : status?.operations || session.operations
  const effective = useMemo<Session>(() => session.hostIntegration ? {
    ...session, operations, title: status?.fileName || session.title,
    scope: operations?.includes('document.edit') && session.scope === 'write' ? 'write' : 'read',
  } : session, [session, operations, status?.fileName])
  const publicationNotice = useAutomaticPublication(effective, status, refresh)
  const syncNotice = session.workspaceManaged && error ? '正在重新连接' : publicationNotice
  const policy = useMemo(() => ({ status, refresh, permits: (op: string) => permits(effective, op), syncNotice }), [effective, refresh, status, syncNotice])
  return <HostContext.Provider value={policy}><div className="host-integration-boundary"
    onCopyCapture={event => { if (!permits(effective, 'document.copy')) event.preventDefault() }}
    onKeyDownCapture={event => { if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'p' && !permits(effective, 'document.print')) event.preventDefault() }}>
    {error && !session.workspaceManaged && <p className="host-session-notice" role="alert">无法确认业务权限，已暂停编辑。请从业务系统重新连接；已保存内容和受保护草稿会保留。</p>}
    {children(effective)}
  </div></HostContext.Provider>
}

type PublicationControlProps = { session: Session; revision: number | null; beforeSave?: () => Promise<number | null> }
export function HostPublicationControl(props: PublicationControlProps) {
  if (!props.session.hostIntegration || props.session.workspaceManaged) return null
  return <ManualPublicationControl {...props} />
}

function ManualPublicationControl({ session, revision, beforeSave }: PublicationControlProps) {
  const { status, refresh } = useHostPolicy()
  const key = publicationKey(session)
  const [attempt, setAttempt] = useState<PublicationAttempt | null>(() => readPublication(key))
  const [mode, setMode] = useState('source-backed')
  const [busy, setBusy] = useState(false), [message, setMessage] = useState('')
  const [result, setResult] = useState<PublicationResult | null>(null)
  useEffect(() => {
    if (!attempt && status?.pendingPublication && result?.state !== 'committed') setAttempt(status.pendingPublication)
  }, [attempt, status?.pendingPublication, result?.state])
  const writable = permits(session, 'document.edit') && permits(session, 'document.publish')
  const publish = async () => {
    if (busy || !writable) return
    setBusy(true); setMessage('')
    try {
      let current = attempt
      if (!current) {
        if (beforeSave && await beforeSave() === null) throw new Error('工作区尚未保存，请先处理未保存内容。')
        const manifest = await (await api(session, '')).json() as { revision: number }
        if (manifest.revision === status?.lastPublishedRevision) { setMessage('当前工作区内容已经回写业务系统。'); return }
        current = { publicationId: crypto.randomUUID(), expectedRevision: manifest.revision, exportMode: mode }
        setAttempt(current)
        rememberPublication(key, current)
      }
      const { result: value, missing, error } = await submitPublication(session, current)
      if (!value) {
        if (missing) { setAttempt(null); forgetPublication(key, current) }
        throw new Error(error)
      }
      setResult(value)
      if (value.state === 'committed') {
        setAttempt(null)
        forgetPublication(key, current)
        setMessage(`工作区 r${value.revision} 已回写为业务版本 ${value.receipt?.externalVersion || ''}`)
        window.dispatchEvent(new CustomEvent('officecli:publication', { detail: { documentId: session.documentId, ...value } }))
      } else {
        if (value.canStartNew) { setAttempt(null); forgetPublication(key, current) }
        setMessage(value.state === 'retrying' ? '业务系统尚未确认。请重试同一次回写，不会另建发布任务。'
        : value.state === 'conflict' ? '业务版本存在冲突，内容已保留，请由业务系统处理。'
          : value.error || '回写尚未完成，内容已保留。')
      }
      await refresh()
    } catch (cause) { setMessage(String(cause)) }
    finally { setBusy(false) }
  }
  const canExport = permits(session, 'document.download') || permits(session, 'document.export')
  if (!writable && !canExport && !permits(session, 'history.view')) return null
  return <details className="host-publication" data-publication-state={result?.state || (status?.pending ? 'pending' : 'saved')}>
    <summary><CloudUpload size={15} /><span><LocalText source={busy ? '回写中' : status?.pending ? '待回写' : '业务版本'} /></span></summary>
    <div className="host-publication-popover">
      <strong>业务文件保存</strong>
      <p>工作区修订 r{revision ?? status?.revision ?? '…'} · 业务版本 {status?.externalVersion || '…'}</p>
      <p>{status?.lastPublishedRevision === null ? '尚未回写业务系统' : `最近回写工作区 r${status?.lastPublishedRevision ?? '…'}`}</p>
      {writable && <><label>回写方式<select aria-label="回写方式" value={attempt?.exportMode || mode} disabled={busy || !!attempt} onChange={event => setMode(event.target.value)}>
        <option value="source-backed">保留原结构</option>
        {!['pdf', 'png', 'jpg', 'jpeg', 'webp', 'excalidraw'].includes(session.format) && <option value="semantic">按内容重新生成</option>}
        {session.format === 'pdf' && <option value="visual">按页面视觉生成</option>}
      </select></label><small>重新生成可能改变复杂排版；回写成功仅确认本次修订。</small>
      <button disabled={busy} onClick={() => void publish()}>{busy && <LoaderCircle className="host-publish-spinner" size={14} />}{attempt ? `重试回写 r${attempt.expectedRevision}` : '回写业务系统'}</button></>}
      {!writable && <p>当前会话没有业务回写权限。</p>}
      {canExport && <small>需要独立副本时可使用导出。</small>}
      {message && <p role="status">{message}</p>}
      {result?.fidelity && <details className="host-fidelity"><summary>本次导出说明 · {result.fidelity.level}</summary>
        {result.fidelity.warnings?.map((warning, i) => <p key={`${warning.code}:${i}`}>{warning.message}</p>)}
        {!!result.fidelity.flattened?.length && <p>已平面化：{result.fidelity.flattened.join('、')}</p>}
        {!!result.fidelity.dropped?.length && <p>未保留：{result.fidelity.dropped.join('、')}</p>}
        <small>业务回执确认的是文件提交；请结合导出说明检查复杂排版。</small>
      </details>}
    </div>
  </details>
}
