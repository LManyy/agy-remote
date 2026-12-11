import type {
  ArtifactDoc,
  ConfigOption,
  ErrorLogItem,
  HealthResponse,
  PendingApprovalRecord,
  ProjectItem,
  QuotaInfo,
  RemoteSettings,
  ShellResult,
  SnapshotResponse,
  StoredTurn,
  TTSStatus,
  TTSVoiceInfo,
  TurnPageResult,
  UploadedImageInfo,
} from '../types'

const TIMEOUT_DEFAULT = 20_000
const TIMEOUT_OPEN = 95_000
const TIMEOUT_LONG = 45_000
const TIMEOUT_MEDIA = 25_000

function resolveTimeout(defaultMs: number): number {
  const override = (window as unknown as { __AGY_TEST_TIMEOUT_MS__?: number }).__AGY_TEST_TIMEOUT_MS__
  if (typeof override === 'number' && override > 0) return override
  return defaultMs
}

async function requestJson<T>(url: string, init?: RequestInit, timeoutMs = TIMEOUT_DEFAULT): Promise<T> {
  const effectiveTimeout = resolveTimeout(timeoutMs)
  const controller = new AbortController()
  const onExternalAbort = () => controller.abort(init?.signal?.reason)
  if (init?.signal) {
    if (init.signal.aborted) controller.abort(init.signal.reason)
    else init.signal.addEventListener('abort', onExternalAbort, { once: true })
  }
  const timer = window.setTimeout(() => {
    const timeoutErr = Object.assign(new Error('请求超时，请检查网络连接'), { code: 'TIMEOUT' })
    controller.abort(timeoutErr)
  }, effectiveTimeout)
  try {
    const resp = await fetch(url, {
      headers: init?.body instanceof FormData ? undefined : { 'Content-Type': 'application/json' },
      ...init,
      signal: controller.signal,
    })
    if (!resp.ok) {
      const data = await resp.json().catch(() => null)
      throw Object.assign(
        new Error(typeof data?.error === 'string' ? data.error : `HTTP ${resp.status}`),
        { status: resp.status, detail: data?.detail },
      )
    }
    return (await resp.json()) as T
  } finally {
    window.clearTimeout(timer)
    init?.signal?.removeEventListener('abort', onExternalAbort)
  }
}

export const api = {
  async getHealth(): Promise<HealthResponse> {
    return await requestJson<HealthResponse>('/api/v1/health', undefined, TIMEOUT_DEFAULT)
  },

  async getSnapshot(sessionId?: string | null, limit = 5): Promise<SnapshotResponse> {
    const params = new URLSearchParams({ limit: String(limit) })
    if (sessionId) params.set('session_id', sessionId)
    return await requestJson<SnapshotResponse>(`/api/v1/snapshot?${params.toString()}`, undefined, TIMEOUT_DEFAULT)
  },

  async listProjects(): Promise<ProjectItem[]> {
    const data = await requestJson<{ projects: ProjectItem[] }>('/api/v1/projects', undefined, TIMEOUT_DEFAULT)
    return data.projects ?? []
  },

  async openAcpSession(payload: {
    cwd: string
    session_id?: string
    sandbox?: boolean
    dangerously_skip_permissions?: boolean
    program?: string
    agent?: string
  }): Promise<{ session: Record<string, unknown> }> {
    return await requestJson(
      '/api/v1/sessions/open',
      { method: 'POST', body: JSON.stringify(payload) },
      TIMEOUT_OPEN,
    )
  },

  async patchSession(
    sessionId: string,
    payload: { title?: string; pinned?: boolean; auto_play?: boolean; approval_sound?: boolean },
  ): Promise<{ session: Record<string, unknown> }> {
    return await requestJson(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}`,
      { method: 'PATCH', body: JSON.stringify(payload) },
      TIMEOUT_DEFAULT,
    )
  },

  async reorderSessions(orderedIds: string[]): Promise<{ ok: boolean }> {
    return await requestJson(
      '/api/v1/sessions/reorder',
      { method: 'PUT', body: JSON.stringify({ ordered_ids: orderedIds }) },
      TIMEOUT_DEFAULT,
    )
  },

  async deleteSession(sessionId: string): Promise<{ ok: boolean }> {
    return await requestJson(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}`,
      { method: 'DELETE' },
      TIMEOUT_LONG,
    )
  },

  async stopAcpSession(sessionId: string): Promise<{ ok: boolean }> {
    return await requestJson(`/api/v1/sessions/${encodeURIComponent(sessionId)}/stop`, { method: 'POST', body: '{}' })
  },

  async closeAcpSession(sessionId: string): Promise<{ ok: boolean }> {
    return await requestJson(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/close`,
      { method: 'POST' },
      TIMEOUT_LONG,
    )
  },

  async restartAcpSession(
    sessionId: string,
    payload: { sandbox: boolean; dangerously_skip_permissions: boolean },
  ): Promise<{ session: Record<string, unknown> }> {
    return await requestJson(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/restart`,
      { method: 'POST', body: JSON.stringify(payload) },
      TIMEOUT_LONG,
    )
  },

  async sendPrompt(
    sessionId: string,
    payload: {
      text: string
      input_kind?: 'text' | 'command' | 'shell'
      images?: { data: string; mime_type: string }[]
      include_tool_details?: boolean
    },
  ): Promise<{ turn: StoredTurn }> {
    return await requestJson(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/prompt`,
      { method: 'POST', body: JSON.stringify(payload) },
      TIMEOUT_DEFAULT,
    )
  },

  async cancelAcpSession(sessionId: string): Promise<{ ok: boolean }> {
    return await requestJson(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/cancel`,
      { method: 'POST' },
      TIMEOUT_DEFAULT,
    )
  },

  async undoAcpSession(sessionId: string): Promise<{ ok: boolean; restored_text: string }> {
    return await requestJson(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/undo`,
      { method: 'POST' },
      TIMEOUT_LONG,
    )
  },

  async setAcpMode(sessionId: string, modeId: string): Promise<{ session: Record<string, unknown> }> {
    return await requestJson(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/mode`,
      { method: 'POST', body: JSON.stringify({ mode_id: modeId }) },
      TIMEOUT_DEFAULT,
    )
  },

  async setAcpConfigOption(
    sessionId: string,
    configId: string,
    value: string,
  ): Promise<{ config_options: ConfigOption[] }> {
    return await requestJson(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/config`,
      { method: 'POST', body: JSON.stringify({ config_id: configId, value }) },
      TIMEOUT_DEFAULT,
    )
  },

  async listTurns(sessionId: string, limit = 5, beforeTurnIndex?: number): Promise<TurnPageResult> {
    const params = new URLSearchParams({ limit: String(limit) })
    if (typeof beforeTurnIndex === 'number') {
      params.set('before_turn_index', String(beforeTurnIndex))
    }
    return await requestJson<TurnPageResult>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/turns?${params.toString()}`,
      undefined,
      TIMEOUT_DEFAULT,
    )
  },

  async uploadImages(sessionId: string, files: File[]): Promise<UploadedImageInfo[]> {
    const form = new FormData()
    for (const file of files) {
      form.append('files', file, file.name || 'image.png')
    }
    const data = await requestJson<{ images: UploadedImageInfo[] }>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/upload-images`,
      { method: 'POST', body: form },
      TIMEOUT_MEDIA,
    )
    return data.images ?? []
  },

  async runReadonlyShell(sessionId: string, command: string): Promise<ShellResult> {
    return await requestJson<ShellResult>(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/shell`,
      { method: 'POST', body: JSON.stringify({ command }) },
      TIMEOUT_MEDIA,
    )
  },

  async listApprovals(): Promise<PendingApprovalRecord[]> {
    const data = await requestJson<{ approvals: PendingApprovalRecord[] }>('/api/v1/approvals', undefined, TIMEOUT_DEFAULT)
    return data.approvals ?? []
  },

  async respondAcpApproval(
    sessionId: string,
    requestId: string | number,
    optionId: string,
    scope?: 'once' | 'session' | 'global',
  ): Promise<{ ok: boolean }> {
    return await requestJson(
      `/api/v1/approvals/${encodeURIComponent(sessionId)}/respond`,
      {
        method: 'POST',
        body: JSON.stringify({
          request_id: requestId,
          option_id: optionId,
          ...(scope && scope !== 'once' ? { scope } : {}),
        }),
      },
      TIMEOUT_DEFAULT,
    )
  },

  async listPermissions(sessionId?: string | null): Promise<{
    session_rules: string[]
    global_rules: string[]
    global_error?: string | null
  }> {
    const params = new URLSearchParams()
    if (sessionId) params.set('session_id', sessionId)
    const qs = params.toString()
    return await requestJson(`/api/v1/permissions${qs ? `?${qs}` : ''}`, undefined, TIMEOUT_DEFAULT)
  },

  async deletePermission(payload: {
    scope: 'session' | 'global'
    session_id?: string | null
    rule: string
  }): Promise<{ ok: boolean }> {
    return await requestJson(
      '/api/v1/permissions',
      { method: 'DELETE', body: JSON.stringify(payload) },
      TIMEOUT_DEFAULT,
    )
  },

  async readArtifact(path: string, sessionId?: string | null): Promise<ArtifactDoc> {
    const params = new URLSearchParams({ path })
    if (sessionId) params.set('session_id', sessionId)
    return await requestJson<ArtifactDoc>(`/api/v1/artifacts?${params.toString()}`, undefined, TIMEOUT_DEFAULT)
  },

  imageUrl(path: string, sessionId?: string | null): string {
    const params = new URLSearchParams({ path })
    if (sessionId) params.set('session_id', sessionId)
    return `/api/v1/media/image?${params.toString()}`
  },

  async getSettings(): Promise<Partial<RemoteSettings>> {
    return await requestJson<Partial<RemoteSettings>>('/api/v1/settings', undefined, TIMEOUT_DEFAULT)
  },

  async patchSettings(patch: Partial<RemoteSettings>): Promise<Partial<RemoteSettings>> {
    return await requestJson<Partial<RemoteSettings>>(
      '/api/v1/settings',
      { method: 'PATCH', body: JSON.stringify(patch) },
      TIMEOUT_DEFAULT,
    )
  },

  async listErrors(level?: string, limit = 100): Promise<{ errors: ErrorLogItem[]; unread_count: number }> {
    const params = new URLSearchParams({ limit: String(limit) })
    if (level) params.set('level', level)
    return await requestJson(`/api/v1/errors?${params.toString()}`, undefined, TIMEOUT_DEFAULT)
  },

  async ackErrors(): Promise<{ ok: boolean }> {
    return await requestJson('/api/v1/errors/ack', { method: 'POST' }, TIMEOUT_DEFAULT)
  },

  async clearErrors(): Promise<{ ok: boolean }> {
    return await requestJson('/api/v1/errors', { method: 'DELETE' }, TIMEOUT_DEFAULT)
  },

  async tailServiceLogs(limit = 150): Promise<string[]> {
    const data = await requestJson<{ lines: string[] }>(`/api/v1/logs/tail?limit=${limit}`, undefined, TIMEOUT_DEFAULT)
    return data.lines ?? []
  },

  // --- P4 语音与本地翻译端点 ---

  async getTTSStatus(): Promise<TTSStatus> {
    return await requestJson<TTSStatus>('/api/v1/tts/status', undefined, TIMEOUT_DEFAULT)
  },

  async listTTSVoices(): Promise<TTSVoiceInfo[]> {
    const data = await requestJson<{ voices: TTSVoiceInfo[] }>('/api/v1/tts/voices', undefined, TIMEOUT_DEFAULT)
    return data.voices ?? []
  },

  async synthesizeTTS(payload: { text: string; speed?: number; voice?: string; pitch?: number }, signal?: AbortSignal): Promise<Blob> {
    const controller = new AbortController()
    const onAbort = () => controller.abort(signal?.reason)
    if (signal?.aborted) onAbort()
    else signal?.addEventListener('abort', onAbort, { once: true })
    const timer = window.setTimeout(() => {
      controller.abort(Object.assign(new Error('语音合成请求超时'), { code: 'TIMEOUT' }))
    }, resolveTimeout(35_000))
    try {
      const resp = await fetch('/api/v1/tts/synthesize', {
        method: 'POST', headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(payload), signal: controller.signal,
      })
      if (!resp.ok) {
        const data = await resp.json().catch(() => null)
        throw Object.assign(new Error(data?.error || `HTTP ${resp.status}`), { status: resp.status })
      }
      return await resp.blob()
    } finally {
      window.clearTimeout(timer)
      signal?.removeEventListener('abort', onAbort)
    }
  },

  async getTranslateStatus(): Promise<import('../types').TranslateStatus> {
    return await requestJson('/api/v1/translate/status', undefined, 10_000)
  },

  async warmupTranslate(model?: string): Promise<{ status?: string; model?: string; already_loaded?: boolean }> {
    return await requestJson(
      '/api/v1/translate/warmup',
      { method: 'POST', body: JSON.stringify(model ? { model } : {}) },
      10_000,
    )
  },

  async restartService(): Promise<{ ok: boolean; status: string }> {
    return await requestJson('/api/v1/service/restart', { method: 'POST', body: '{}' }, TIMEOUT_DEFAULT)
  },

  async translateText(payload: { text: string; target_lang?: string; model?: string }, signal?: AbortSignal): Promise<{ translation: string; cached: boolean; short_circuited: boolean; model?: string | null }> {
    return await requestJson('/api/v1/translate', { method: 'POST', body: JSON.stringify(payload), signal }, 95_000)
  },

  // --- P5 账号配额端点 ---

  async getQuota(refresh = false): Promise<{
    quota: QuotaInfo
    session_quotas?: Record<string, QuotaInfo>
    stale?: boolean
    error?: string
  }> {
    const suffix = refresh ? '?refresh=1' : ''
    const data = await requestJson<{
      quota?: QuotaInfo
      session_quotas?: Record<string, QuotaInfo>
      stale?: boolean
      error?: string
    }>(
      `/api/v1/quota${suffix}`,
      undefined,
      35_000,
    )
    return {
      quota: data.quota ?? {},
      session_quotas: data.session_quotas,
      stale: data.stale,
      error: data.error,
    }
  },
  async getSessionQa(sessionId: string): Promise<{ doc: QaDocument; path: string }> {
    return await requestJson(`/api/v1/sessions/${encodeURIComponent(sessionId)}/qa`, undefined, TIMEOUT_DEFAULT)
  },

  async syncSessionQa(
    sessionId: string,
    payload: { base_rev: number; chains: QaChain[] },
  ): Promise<{ doc: QaDocument; path: string }> {
    return await requestJson(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/qa/sync`,
      { method: 'POST', body: JSON.stringify(payload) },
      TIMEOUT_DEFAULT,
    )
  },

  async sendSessionQa(
    sessionId: string,
    payload: { base_rev: number; chains: QaChain[]; include_tool_details?: boolean; image_paths?: string[] },
  ): Promise<{ doc: QaDocument; path: string; turn?: StoredTurn }> {
    return await requestJson(
      `/api/v1/sessions/${encodeURIComponent(sessionId)}/qa/send`,
      { method: 'POST', body: JSON.stringify(payload) },
      TIMEOUT_DEFAULT,
    )
  },
}

export interface QaNode {
  id: string
  role: 'U' | 'A'
  content: string
  submitted: boolean
  done: boolean
  created_at: string
}

export interface QaChain {
  id: string
  title: string
  rev: number
  nodes: QaNode[]
}

export interface QaDocument {
  version: number
  session_id: string
  rev: number
  chains: QaChain[]
}

export function buildWsUrl(): string {
  const proto = window.location.protocol === 'https:' ? 'wss:' : 'ws:'
  return `${proto}//${window.location.host}/ws`
}
