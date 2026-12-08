import { useEffect, useRef, useState } from 'react'
import { api, type Session } from './api'

export type PublicationAttempt = { publicationId: string; expectedRevision: number; exportMode: string }
export type PublicationResult = {
  state: string; revision: number
  fidelity?: { level?: string; warnings?: { code: string; message: string }[]; dropped?: string[]; flattened?: string[] }
  error?: string; canStartNew?: boolean; receipt?: { externalVersion: string }
}
type PublicationStatus = {
  revision: number; lastPublishedRevision: number | null; pendingPublication?: PublicationAttempt | null
}

export function publicationKey(session: Session) {
  return `officecli-publication:${session.userId}:${session.documentId}`
}

export function readPublication(key: string): PublicationAttempt | null {
  try {
    const value = JSON.parse(sessionStorage.getItem(key) || 'null') as PublicationAttempt | null
    return value && /^[a-f0-9-]{36}$/.test(value.publicationId) && Number.isSafeInteger(value.expectedRevision)
      && ['source-backed', 'semantic', 'visual'].includes(value.exportMode) ? value : null
  } catch { return null }
}

export function rememberPublication(key: string, value: PublicationAttempt) {
  try { sessionStorage.setItem(key, JSON.stringify(value)) } catch { /* Server intent is durable. */ }
}

export function forgetPublication(key: string, value: PublicationAttempt) {
  try {
    if (readPublication(key)?.publicationId === value.publicationId) sessionStorage.removeItem(key)
  } catch { /* Optional browser storage. */ }
}

export async function submitPublication(session: Session, attempt: PublicationAttempt) {
  const auth = await (await api(session, '/auth', { signal: AbortSignal.timeout(15_000) })).json() as { collaborationEpoch: number }
  const path = `${session.apiUrl || '/v1/documents'}/${encodeURIComponent(session.documentId)}/publications`
  const authorization = { Authorization: `Bearer ${session.accessToken?.() || session.token}` }
  const response = await fetch(path, {
    method: 'POST',
    headers: { ...authorization, 'Content-Type': 'application/json', 'X-HCD-Collaboration-Epoch': String(auth.collaborationEpoch) },
    body: JSON.stringify(attempt),
    signal: AbortSignal.timeout(90_000),
  })
  const result = await response.json() as PublicationResult
  if (result.state) return { result, missing: false, error: '' }
  // A lost response is not permission to create another job. Confirm the old
  // ID was never recorded before replacing a stale attempt.
  const missing = [400, 409].includes(response.status) && await fetch(`${path}/${attempt.publicationId}`, {
    headers: authorization, signal: AbortSignal.timeout(15_000),
  }).then(check => check.status === 404)
  return { result: null, missing, error: result.error || `回写请求失败（${response.status}）` }
}

/** The Foldly workbench updates the native file from saved revisions. External
 * host integrations can still choose an export mode and publish explicitly. */
export function useAutomaticPublication(session: Session, status: PublicationStatus | null, refresh: () => Promise<void>) {
  const [notice, setNotice] = useState('')
  const latest = useRef({ session, status, refresh })
  latest.current = { session, status, refresh }
  const enabled = !!session.workspaceManaged && !!session.hostIntegration
  const key = publicationKey(session)
  useEffect(() => {
    if (!enabled) return
    let active = true, timer: ReturnType<typeof setTimeout>
    let acknowledged = 0, stoppedRevision: number | null = null
    let attempt: PublicationAttempt | null = null
    const show = (value: string) => { if (active) setNotice(value) }
    const tick = async () => {
      let delay = 3_000
      try {
        const current = latest.current
        const remote = current.status
        const allowed = current.session.scope === 'write' && current.session.operations?.includes('document.publish')
        if (!remote || !allowed) { show(''); return }
        acknowledged = Math.max(acknowledged, remote.lastPublishedRevision ?? 0)
        const cached = attempt ?? readPublication(key)
        if (cached && cached.expectedRevision <= acknowledged) forgetPublication(key, cached)
        const serverAttempt = remote.pendingPublication
        attempt = serverAttempt && serverAttempt.expectedRevision > acknowledged ? serverAttempt
          : cached?.exportMode === 'source-backed' && cached.expectedRevision > acknowledged ? cached : null
        if (!attempt && remote.revision <= acknowledged) { stoppedRevision = null; show(''); return }
        if ((attempt?.expectedRevision ?? remote.revision) === stoppedRevision) return
        const next: PublicationAttempt = attempt ?? {
          publicationId: crypto.randomUUID(), expectedRevision: remote.revision, exportMode: 'source-backed',
        }
        attempt = next
        rememberPublication(key, next)
        show('正在更新文件版本')
        const { result, missing } = await submitPublication(current.session, next)
        if (!active) return
        if (result?.state === 'committed') {
          acknowledged = Math.max(acknowledged, result.revision)
          forgetPublication(key, next)
          attempt = null
          show('')
        } else {
          if (missing || result?.canStartNew) { forgetPublication(key, next); attempt = null }
          if (result && result.state !== 'retrying') stoppedRevision = next.expectedRevision
          delay = 10_000
          show('文件版本待更新')
        }
        await current.refresh().catch(() => {})
      } catch {
        delay = 10_000
        show('文件版本待更新')
      } finally {
        if (active) timer = setTimeout(() => void tick(), delay)
      }
    }
    void tick()
    return () => { active = false; clearTimeout(timer) }
  }, [enabled, key, session.apiUrl])
  return notice
}
