import { computed, onScopeDispose, ref, watch } from 'vue'
import { defineStore } from 'pinia'
import { api, buildWsUrl } from '../api/client'
import type {
  AvailableCommand,
  ConfigOption,
  ErrorLogItem,
  PendingApprovalRecord,
  PlayCursor,
  ProjectItem,
  QuotaInfo,
  RemoteSettings,
  ServiceState,
  SessionRuntimeView,
  ShellCardItem,
  StoredTurn,
  SwarmStatus,
  TTSStatus,
  TTSVoiceInfo,
} from '../types'
import {
  isMobileDevice,
  isSystemTTSSupported,
  listSystemTTSVoices,
  normalizeForTTS,
  SegmentAudioPlayer,
  SystemSpeechPlayer,
  playApprovalChime,
} from '../utils/audioPlayer'
import { buildTurnBlocks, type TurnBlock } from '../utils/turnBlocks'

const volumeKey = 'agy-remote.volume'
const pcTtsSwitchKey = 'agy-remote.pcTtsSwitch'
const localAutoPlayKey = 'agy-remote.localAutoPlay'
const localSessionAutoPlayKey = 'agy-remote.sessionAutoPlay'
const splitStorageKey = 'agy-remote.splitSessionIds'

const DEFAULT_SETTINGS: RemoteSettings = {
  skip_code_blocks: true,
  skip_urls: true,
  speak_link_text: true,
  path_filename_only: true,
  include_thinking: true,
  translate_non_zh_summary: true,
  prewarm_translate_on_send: true,
  preempt_summary_by_content: true,
  speed: 1.0,
  voice: '',
  approval_sound_enabled: true,
  auto_jump_new_message: true,
  auto_switch_session: false,
  auto_promote_new_message_tab: false,
}

function readLocalAutoPlay(): boolean {
  try {
    return localStorage.getItem(localAutoPlayKey) === '1'
  } catch {
    return false
  }
}

function readLocalSessionAutoPlay(): Record<string, boolean> {
  try {
    const raw = localStorage.getItem(localSessionAutoPlayKey)
    if (!raw) return {}
    const parsed = JSON.parse(raw)
    return parsed && typeof parsed === 'object' ? (parsed as Record<string, boolean>) : {}
  } catch {
    return {}
  }
}

function saveLocalSessionAutoPlay(map: Record<string, boolean>) {
  try {
    localStorage.setItem(localSessionAutoPlayKey, JSON.stringify(map))
  } catch {
    // ignore
  }
}

function readVolume(): number {
  try {
    const raw = localStorage.getItem(volumeKey)
    const value = Number(raw)
    if (raw?.trim() && Number.isFinite(value)) return Math.min(1, Math.max(0, value))
  } catch {
    // ignore
  }
  return 1
}

function readPcTtsSwitch(): boolean {
  try {
    return localStorage.getItem(pcTtsSwitchKey) === '1'
  } catch {
    return false
  }
}

function readSplitIds(): string[] {
  try {
    const raw = localStorage.getItem(splitStorageKey)
    if (!raw) return []
    const arr = JSON.parse(raw)
    return Array.isArray(arr) ? arr.filter((x): x is string => typeof x === 'string') : []
  } catch {
    return []
  }
}

function saveSplitIds(ids: string[]) {
  try {
    localStorage.setItem(splitStorageKey, JSON.stringify(ids))
  } catch {
    // ignore
  }
}

function normalizeSession(raw: Record<string, unknown>): SessionRuntimeView {
  const parseJsonArr = <T>(val: unknown): T[] => {
    if (Array.isArray(val)) return val as T[]
    if (typeof val === 'string') {
      try {
        const parsed = JSON.parse(val)
        return Array.isArray(parsed) ? (parsed as T[]) : []
      } catch {
        return []
      }
    }
    return []
  }

  return {
    session_id: String(raw.session_id || ''),
    cwd: String(raw.cwd || ''),
    title: String(raw.title || ''),
    custom_title: Boolean(raw.custom_title),
    pinned: Boolean(raw.pinned),
    sort_order: typeof raw.sort_order === 'number' ? raw.sort_order : 0,
    auto_play: raw.auto_play !== false,
    approval_sound: raw.approval_sound !== false,
    mode_id: String(raw.mode_id || 'default'),
    model_id: String(raw.model_id || ''),
    config_options: parseJsonArr<ConfigOption>(raw.config_options ?? raw.config_options_json),
    available_commands: parseJsonArr<AvailableCommand>(raw.available_commands ?? raw.available_commands_json),
    usage_used: Number(raw.usage_used || 0),
    usage_size: Number(raw.usage_size || 0),
    sandbox: Boolean(raw.sandbox),
    skip_permissions: Boolean(raw.skip_permissions),
    process_pid: typeof raw.process_pid === 'number' ? raw.process_pid : null,
    run_state: String(raw.run_state || 'idle').toLowerCase(),
    active_tasks: typeof raw.active_tasks === 'number' ? raw.active_tasks : 0,
    created_at: typeof raw.created_at === 'string' ? raw.created_at : undefined,
    updated_at: String(raw.updated_at || new Date().toISOString()),
  }
}

export interface TtsFilterOptions {
  skip_code_blocks?: boolean
  skip_urls?: boolean
  speak_link_text?: boolean
  path_filename_only?: boolean
}

/** 按用户语音过滤设置预处理 Markdown 文本并按字符和标点安全分段。 */
export function splitSegmentsForPlay(raw: string, opts: TtsFilterOptions = {}): string[] {
  const skipCode = opts.skip_code_blocks !== false
  const skipUrls = opts.skip_urls !== false
  const speakLinkText = opts.speak_link_text !== false
  const pathFilenameOnly = opts.path_filename_only !== false

  let text = raw
  if (skipCode) {
    text = text.replace(/```[\s\S]*?(?:```|$)|~~~[\s\S]*?(?:~~~|$)/g, ' ')
  }
  text = text.replace(/!\[[^\]]*\]\([^)]*\)/g, ' ')
  if (speakLinkText) {
    text = text.replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
  }
  if (skipUrls) {
    text = text.replace(/https?:\/\/[^\s，。！？；<>]+/g, ' ')
  }
  if (pathFilenameOnly) {
    text = text.replace(/(?:\/[\w.-]+){2,}/g, match => match.split('/').pop() || match)
  }
  const result: string[] = []
  for (const paragraph of text.split(/\n+/)) {
    let chars = Array.from(normalizeForTTS(paragraph))
    while (chars.length) {
      let end = Math.min(180, chars.length)
      if (chars.length > 180) {
        let boundary = -1
        for (let i = end - 1; i >= 0; i--) {
          if (/[。！？；.!?;]/.test(chars[i]) && !(chars[i] === '.' && /\d/.test(chars[i - 1] || '') && /\d/.test(chars[i + 1] || ''))) { boundary = i + 1; break }
        }
        if (boundary < 0) {
          for (let i = end - 1; i >= 0; i--) {
            if (/[，、,]/.test(chars[i])) { boundary = i + 1; break }
          }
        }
        if (boundary > 0) end = boundary
      }
      const segment = chars.slice(0, end).join('').trim()
      chars = chars.slice(end)
      if (segment) {
        const previous = result[result.length - 1]
        if (previous && (Array.from(previous).length < 20 || Array.from(segment).length < 20)
          && Array.from(previous).length + Array.from(segment).length + 1 <= 180) {
          result[result.length - 1] += ` ${segment}`
        } else result.push(segment)
      }
    }
  }
  return result
}

type AcpWsEvent =
  | { type: 'service_state_changed'; data: { service_state: ServiceState } }
  | { type: 'session_snapshot'; data: Record<string, unknown> }
  | { type: 'session_updated'; data: Record<string, unknown> }
  | { type: 'session_deleted'; data: { session_id: string } }
  | { type: 'sessions_reordered'; data: { ordered_ids: string[] } }
  | { type: 'settings_updated'; data: Partial<RemoteSettings> }
  | { type: 'error_logs_updated'; data: { unread_count: number } }
  | { type: 'turn_started'; data: StoredTurn }
  | { type: 'turn_created'; data: StoredTurn }
  | { type: 'turn_updated'; data: StoredTurn }
  | { type: 'turn_finished'; data: StoredTurn }
  | { type: 'approval_requested'; data: PendingApprovalRecord }
  | { type: 'approval_resolved'; data: { session_id: string; request_id: string | number } }
  | {
      type: 'session_config_updated'
      data: { session_id: string; mode_id: string; model_id: string; config_options: ConfigOption[] }
    }
  | { type: 'session_commands_updated'; data: { session_id: string; commands: AvailableCommand[] } }
  | { type: 'session_usage_updated'; data: { session_id: string; used: number; size: number } }
  | { type: 'extension_metadata_updated'; data: { session_id: string; kind: string; payload: unknown } }

export const useRemoteStore = defineStore('remote', () => {
  // --- 服务与连接状态 ---
  const wsConnected = ref(false)
  const serverUpdated = ref(false)
  const serviceState = ref<ServiceState>('running')
  const isServiceDraining = computed(
    () => serviceState.value === 'draining' || serviceState.value === 'stopped',
  )
  const agyVersion = ref('')

  // --- TTS 与音量状态 ---
  const usingSystemTTS = ref(isMobileDevice())
  const ttsStatus = ref<TTSStatus>({ enabled: false, online: false, base_url: '', source_dir: '', error: '' })
  const ttsEnabled = computed(() => usingSystemTTS.value
    ? isSystemTTSSupported()
    : Boolean(pcTtsSwitch.value && ttsStatus.value.enabled && ttsStatus.value.online))
  const pcTtsSwitch = ref(readPcTtsSwitch())
  const pcTtsConnState = ref<'off' | 'connecting' | 'connected' | 'error'>('off')
  const voices = ref<TTSVoiceInfo[]>([])
  const volume = ref(readVolume())
  const isPlaying = ref(false)
  const isPaused = ref(false)
  const isSynthesizing = ref(false)

  // --- 账号 5h/7d 配额状态 ---
  const fallbackQuota = ref<QuotaInfo>({})
  const sessionQuotas = ref<Record<string, QuotaInfo>>({})
  const refreshingQuota = ref(false)

  // --- 会话、分屏与 ACP 领域状态 ---
  const sessions = ref<SessionRuntimeView[]>([])
  const selectedSessionId = ref<string | null>(null)
  const splitSessionIds = ref<string[]>(readSplitIds())
  const maxExtraSplits = ref(0)

  const turnsBySession = ref<Record<string, StoredTurn[]>>({})
  const hasMoreBySession = ref<Record<string, boolean>>({})
  const totalTurnsBySession = ref<Record<string, number>>({})
  const shellCardsBySession = ref<Record<string, ShellCardItem[]>>({})
  const swarmStatuses = ref<Record<string, SwarmStatus | null>>({})

  const pendingApprovals = ref<PendingApprovalRecord[]>([])
  const restartingSessionIds = ref<Set<string>>(new Set())
  const sendingSessionIds = ref<Set<string>>(new Set())
  const stoppingSessionIds = ref<Set<string>>(new Set())

  const projects = ref<ProjectItem[]>([])
  const settings = ref<RemoteSettings>({ ...DEFAULT_SETTINGS })

  // --- 统一错误与日志中心 ---
  const errorMessage = ref('')
  const backendErrors = ref<ErrorLogItem[]>([])
  const localErrors = ref<ErrorLogItem[]>([])
  const unreadErrorCount = ref(0)

  let localErrSeq = -1
  let initialBuildId = ''
  let ws: WebSocket | null = null
  let reconnectTimer: number | null = null
  let pingTimer: number | null = null
  let quotaTimer: number | null = null
  let lastQuotaRefreshAt = 0
  let wsDisconnectedAt: number | null = null
  const wsReconnectExhausted = ref(false)
  let disposed = false

  const selectedSession = computed(
    () => sessions.value.find(s => s.session_id === selectedSessionId.value) ?? null,
  )

  const activeSplitIds = computed(() =>
    splitSessionIds.value
      .filter(id => sessions.value.some(s => s.session_id === id))
      .slice(0, maxExtraSplits.value),
  )

  const errors = computed<ErrorLogItem[]>(() =>
    [...localErrors.value, ...backendErrors.value].sort((a, b) =>
      b.created_at.localeCompare(a.created_at),
    ),
  )

  const currentQuota = computed<QuotaInfo>(() => {
    const sid = selectedSessionId.value
    if (sid && sessionQuotas.value[sid]) return sessionQuotas.value[sid]
    return fallbackQuota.value
  })

  function setVolume(next: number) {
    const clamped = Math.min(1, Math.max(0, next))
    volume.value = clamped
    audioPlayer.setVolume(clamped)
    speechPlayer.setVolume(clamped)
    try {
      localStorage.setItem(volumeKey, String(clamped))
    } catch {
      // ignore
    }
  }

  // --- 本地自动播放开关（全局与单会话均按端独立，不跨端同步）与单游标播放状态 ---
  const localAutoPlay = ref<boolean>(readLocalAutoPlay())
  const localSessionAutoPlay = ref<Record<string, boolean>>(readLocalSessionAutoPlay())
  const playCursor = ref<PlayCursor | null>(null)
  const activeBlockSegments = ref<string[]>([])
  const currentSegmentIndex = ref(0)
  const autoplayBlocked = ref(false)
  const currentPlayKey = computed(() =>
    playCursor.value ? `${playCursor.value.turnId}:${playCursor.value.blockIndex}` : '',
  )
  const currentPlayingTurnId = computed(() => playCursor.value?.turnId ?? null)
  const currentPlayingBlockIndex = computed(() => playCursor.value?.blockIndex ?? null)
  const audioPlayer = new SegmentAudioPlayer()
  const speechPlayer = new SystemSpeechPlayer()
  // 记录已自动播报过的段落水印（sessionId -> Set<"turnId:blockIndex">），防止同一闭合段重复起播
  const autoPlayedBlockKeys = new Map<string, Set<string>>()
  let playbackGeneration = 0
  let playbackController: AbortController | null = null
  let prefetch = new Map<number, Promise<Blob>>()
  let pausedInPlace = false
  let ttsRefreshGeneration = 0
  let pcTtsTimer: number | undefined

  function persistLocalAutoPlay() {
    try { localStorage.setItem(localAutoPlayKey, localAutoPlay.value ? '1' : '0') } catch { /* 浏览器可能禁止存储。 */ }
  }

  function getSessionAutoPlay(sessionId: string): boolean {
    return localSessionAutoPlay.value[sessionId] !== false
  }

  function isSessionAutoPlay(sessionId: string): boolean {
    return localAutoPlay.value && getSessionAutoPlay(sessionId)
  }

  function toggleGlobalAutoPlay() {
    localAutoPlay.value = !localAutoPlay.value
    persistLocalAutoPlay()
    if (localAutoPlay.value) {
      // 从手动切换为自动播放时，游标指向末尾
      if (!isPlaying.value) {
        playCursor.value = null
      }
    } else {
      // 从自动切换为手动播放时，停止播放并回到末尾待命
      stopPlayback(true)
    }
  }

  function persistPcTtsSwitch() {
    try { localStorage.setItem(pcTtsSwitchKey, pcTtsSwitch.value ? '1' : '0') } catch { /* 浏览器可能禁止存储。 */ }
  }

  async function togglePcTts() {
    if (pcTtsSwitch.value) {
      pcTtsSwitch.value = false
      pcTtsConnState.value = 'off'
      ttsRefreshGeneration++
      window.clearTimeout(pcTtsTimer)
      stopPlayback(true)
      persistPcTtsSwitch()
      return
    }
    pcTtsSwitch.value = true
    pcTtsConnState.value = 'connecting'
    persistPcTtsSwitch()
    pcTtsTimer = window.setTimeout(() => {
      if (pcTtsConnState.value !== 'connecting') return
      ttsRefreshGeneration++
      failPcTts(new Error('TTS 服务 5 秒内未连接成功'))
    }, 5000)
    await refreshTTS()
  }

  function failPcTts(error: unknown) {
    window.clearTimeout(pcTtsTimer)
    pcTtsSwitch.value = false
    pcTtsConnState.value = 'error'
    persistPcTtsSwitch()
    stopPlayback(true)
    reportError('tts_connect', error)
  }

  function resetPlayers() {
    playbackGeneration++
    playbackController?.abort()
    playbackController = null
    prefetch.clear()
    pausedInPlace = false
    audioPlayer.stop()
    speechPlayer.stop()
    isSynthesizing.value = false
    progress.value = { currentTime: 0, duration: 0 }
  }

  /**
   * 停止播放并进入待命态；resetCursor=true 时游标回到末尾（null），否则保留当前段落游标。
   */
  function stopPlayback(resetCursor = true) {
    resetPlayers()
    isPlaying.value = false
    isPaused.value = false
    autoplayBlocked.value = false
    activeBlockSegments.value = []
    currentSegmentIndex.value = 0
    if (resetCursor) {
      playCursor.value = null
    }
  }

  function playbackError(error: Error) {
    stopPlayback(true)
    reportError('tts_play', error)
  }

  function blockedPlayback() {
    isPlaying.value = false
    isPaused.value = false
    autoplayBlocked.value = true
  }

  function currentTtsFilterOptions(): TtsFilterOptions {
    return {
      skip_code_blocks: settings.value.skip_code_blocks,
      skip_urls: settings.value.skip_urls,
      speak_link_text: settings.value.speak_link_text,
      path_filename_only: settings.value.path_filename_only,
    }
  }

  function getBlocksForTurn(turn: StoredTurn): TurnBlock[] {
    const translated = settings.value.translate_non_zh_summary ? thinkingTranslations.value[turn.id] : undefined
    return buildTurnBlocks(turn, {
      includeThinking: settings.value.include_thinking,
      thinkingText: translated || turn.thinking_text,
      filterOptions: {
        skip_code_blocks: settings.value.skip_code_blocks,
        skip_urls: settings.value.skip_urls,
        speak_link_text: settings.value.speak_link_text,
        path_filename_only: settings.value.path_filename_only,
      },
    })
  }

  interface PlayableBlockRef {
    sessionId: string
    turn: StoredTurn
    block: TurnBlock
  }

  function listPlayableBlocks(sessionId: string): PlayableBlockRef[] {
    const turns = turnsBySession.value[sessionId] || []
    const result: PlayableBlockRef[] = []
    for (const turn of turns) {
      const blocks = getBlocksForTurn(turn)
      for (const block of blocks) {
        if (block.playable) {
          result.push({ sessionId, turn, block })
        }
      }
    }
    return result
  }

  function markBlockAutoPlayed(sessionId: string, turnId: number, blockIndex: number) {
    let set = autoPlayedBlockKeys.get(sessionId)
    if (!set) {
      set = new Set<string>()
      autoPlayedBlockKeys.set(sessionId, set)
    }
    set.add(`${turnId}:${blockIndex}`)
  }

  function markAllCurrentBlocksSeen(sessionId: string) {
    const refs = listPlayableBlocks(sessionId)
    let set = autoPlayedBlockKeys.get(sessionId)
    if (!set) {
      set = new Set<string>()
      autoPlayedBlockKeys.set(sessionId, set)
    }
    for (const r of refs) {
      set.add(`${r.turn.id}:${r.block.index}`)
    }
  }

  function findNextPlayableBlock(cursor: PlayCursor): PlayableBlockRef | null {
    const refs = listPlayableBlocks(cursor.sessionId)
    const turns = turnsBySession.value[cursor.sessionId] || []
    const curTurn = turns.find(t => t.id === cursor.turnId)
    const curTurnIdx = curTurn ? curTurn.turn_index : -1
    for (const r of refs) {
      if (r.turn.turn_index > curTurnIdx) return r
      if (r.turn.id === cursor.turnId && r.block.index > cursor.blockIndex) return r
    }
    return null
  }

  function findPrevPlayableBlock(cursor: PlayCursor): PlayableBlockRef | null {
    const refs = listPlayableBlocks(cursor.sessionId)
    const turns = turnsBySession.value[cursor.sessionId] || []
    const curTurn = turns.find(t => t.id === cursor.turnId)
    const curTurnIdx = curTurn ? curTurn.turn_index : Number.MAX_SAFE_INTEGER
    let prev: PlayableBlockRef | null = null
    for (const r of refs) {
      if (r.turn.turn_index < curTurnIdx || (r.turn.id === cursor.turnId && r.block.index < cursor.blockIndex)) {
        prev = r
      } else {
        break
      }
    }
    return prev
  }

  const canPlayPrev = computed(() => {
    const sid = selectedSessionId.value
    if (!sid || !ttsEnabled.value) return false
    const refs = listPlayableBlocks(sid)
    if (!refs.length) return false
    if (!playCursor.value || playCursor.value.sessionId !== sid) return true
    return Boolean(findPrevPlayableBlock(playCursor.value))
  })

  const canPlayNext = computed(() => {
    const sid = selectedSessionId.value
    if (!sid || !ttsEnabled.value) return false
    // 游标在末尾时下一条置灰
    if (!playCursor.value || playCursor.value.sessionId !== sid) return false
    return Boolean(findNextPlayableBlock(playCursor.value))
  })

  audioPlayer.onTimeUpdate = value => { progress.value = value }
  audioPlayer.onError = speechPlayer.onError = playbackError
  audioPlayer.onAutoplayBlocked = speechPlayer.onAutoplayBlocked = blockedPlayback
  audioPlayer.onEnded = speechPlayer.onEnded = () => {
    if (!isPlaying.value) return
    if (currentSegmentIndex.value + 1 < activeBlockSegments.value.length) {
      currentSegmentIndex.value++
      void playCurrentSegment(playbackGeneration)
      return
    }
    const cursor = playCursor.value
    if (!cursor) {
      stopPlayback(true)
      return
    }
    markBlockAutoPlayed(cursor.sessionId, cursor.turnId, cursor.blockIndex)
    // 手动播放模式（含单会话关闭自动播放）：播完当前段不续读，游标回到末尾
    if (!isSessionAutoPlay(cursor.sessionId)) {
      stopPlayback(true)
      return
    }
    // 自动播放模式：持续向下续读，到末尾后进入待命态且游标指向末尾
    const next = findNextPlayableBlock(cursor)
    if (next) {
      startBlockPlayback(next.sessionId, next.turn.id, next.block.index, next.block.speechSegments)
    } else {
      stopPlayback(true)
      // 播放结束进入待命态后，若存在待跳转会话则尝试触发
      flushPendingSessionJump()
    }
  }

  function fetchSegment(index: number): Promise<Blob> {
    const existing = prefetch.get(index)
    if (existing) return existing
    const segText = activeBlockSegments.value[index] || ''
    const promise = api.synthesizeTTS(
      { text: segText, speed: settings.value.speed, voice: settings.value.voice || undefined },
      playbackController?.signal,
    )
    void promise.catch(() => {})
    prefetch.set(index, promise)
    return promise
  }

  async function playCurrentSegment(generation: number) {
    const segments = activeBlockSegments.value
    const index = currentSegmentIndex.value
    if (!segments[index] || generation !== playbackGeneration) return
    progress.value = { currentTime: 0, duration: 0 }
    if (usingSystemTTS.value) {
      speechPlayer.playText(segments[index]!, {
        rate: settings.value.speed,
        volume: volume.value,
        voiceName: settings.value.voice || undefined,
      })
      return
    }
    isSynthesizing.value = true
    try {
      const blob = await fetchSegment(index)
      if (generation !== playbackGeneration) return
      prefetch.delete(index)
      isSynthesizing.value = false
      if (isPlaying.value) {
        await audioPlayer.playBlob(blob, volume.value)
      }
      if (generation === playbackGeneration && index + 1 < segments.length) {
        void fetchSegment(index + 1)
      }
    } catch (error) {
      if (generation === playbackGeneration) playbackError(error instanceof Error ? error : new Error(String(error)))
    }
  }

  function startBlockPlayback(sessionId: string, turnId: number, blockIndex: number, rawSegments: string[]) {
    if (!ttsEnabled.value) return
    const segments = rawSegments.filter(Boolean)
    if (!segments.length) return
    resetPlayers()
    playCursor.value = { sessionId, turnId, blockIndex }
    activeBlockSegments.value = segments
    currentSegmentIndex.value = 0
    isPlaying.value = true
    isPaused.value = false
    autoplayBlocked.value = false
    playbackController = new AbortController()
    markBlockAutoPlayed(sessionId, turnId, blockIndex)
    void playCurrentSegment(playbackGeneration)
  }

  /** 双击某段落起播（自动模式下向后续读，手动模式下播完本段后游标回末尾）。 */
  function playBlock(sessionId: string, turnId: number, blockIndex: number) {
    if (!ttsEnabled.value) return
    const turns = turnsBySession.value[sessionId] || []
    const turn = turns.find(t => t.id === turnId)
    if (!turn) return
    const blocks = getBlocksForTurn(turn)
    const block = blocks.find(b => b.index === blockIndex)
    if (!block || !block.playable) return
    startBlockPlayback(sessionId, turnId, blockIndex, block.speechSegments)
  }

  function playSegments(segments: string[], _meta?: { key?: string; sessionId?: string; title?: string }) {
    if (!ttsEnabled.value) return
    const filterOpts = currentTtsFilterOptions()
    const prepared = segments.flatMap(seg => splitSegmentsForPlay(seg, filterOpts))
    if (!prepared.length) return
    resetPlayers()
    activeBlockSegments.value = prepared
    currentSegmentIndex.value = 0
    isPlaying.value = true
    isPaused.value = false
    autoplayBlocked.value = false
    playbackController = new AbortController()
    void playCurrentSegment(playbackGeneration)
  }

  /** 播放指定卡片：仅播放正文部分的首个可读段。 */
  function playTurn(turn: StoredTurn, sessionId: string) {
    if (!ttsEnabled.value) return
    const blocks = getBlocksForTurn(turn)
    const firstContent = blocks.find(b => b.section === 'content' && b.playable)
    if (firstContent) {
      startBlockPlayback(sessionId, turn.id, firstContent.index, firstContent.speechSegments)
      return
    }
    const firstAny = blocks.find(b => b.playable)
    if (firstAny) {
      startBlockPlayback(sessionId, turn.id, firstAny.index, firstAny.speechSegments)
    }
  }

  /** 卡片内容增量更新或完成时，按单游标规则触发自动续读或运行中摘要抢占。 */
  function handleTurnPlaybackProgress(turn: StoredTurn, prevStatus?: string) {
    const sid = turn.session_id
    if (!ttsEnabled.value || !isSessionAutoPlay(sid)) return
    if (sid !== selectedSessionId.value) return

    const blocks = getBlocksForTurn(turn)
    const playableBlocks = blocks.filter(b => b.playable)
    if (!playableBlocks.length) return

    // 情况 1：正在播放当前会话
    if (isPlaying.value && playCursor.value && playCursor.value.sessionId === sid) {
      const curTurn = (turnsBySession.value[sid] || []).find(t => t.id === playCursor.value?.turnId)
      if (!curTurn) return
      // 正在读历史已完成卡片：严格按顺序向下，不受新消息或正文到达影响；
      // 若更新前仍处于 running（例如正文随 turn_finished 一并到达），允许切断摘要并切播正文
      const wasRunning = prevStatus === 'running' || curTurn.status === 'running'
      if (!wasRunning) return
      // 正在读运行中卡片的摘要段：正文到达时马上切断播放并直接播放正文
      if (curTurn.id === turn.id) {
        const curBlock = blocks.find(b => b.index === playCursor.value?.blockIndex)
        if (curBlock?.section === 'thinking' && settings.value.preempt_summary_by_content) {
          const firstContent = playableBlocks.find(b => b.section === 'content')
          if (firstContent) {
            // 将该卡片剩余未播摘要标记为已跳过，立即切断并播正文
            for (const b of blocks) {
              if (b.section === 'thinking') markBlockAutoPlayed(sid, turn.id, b.index)
            }
            startBlockPlayback(sid, turn.id, firstContent.index, firstContent.speechSegments)
          }
        }
      }
      return
    }

    // 情况 2：待命态（未播放）
    const playedSet = autoPlayedBlockKeys.get(sid)
    const hasContent = playableBlocks.some(b => b.section === 'content')
    // 若游标位于末尾（null），自动从新到达的完整段落续读
    if (playCursor.value === null) {
      const candidate = playableBlocks.find(b => {
        if (playedSet?.has(`${turn.id}:${b.index}`)) return false
        if (hasContent && settings.value.preempt_summary_by_content && b.section === 'thinking') {
          markBlockAutoPlayed(sid, turn.id, b.index)
          return false
        }
        return true
      })
      if (candidate) {
        // 开启非中文摘要翻译且尚无译文时，等待中文译文到达后再起播，不抢播英文原文
        if (
          candidate.section === 'thinking' &&
          settings.value.translate_non_zh_summary &&
          /[a-zA-Z]{3,}/.test(turn.thinking_text) &&
          !thinkingTranslations.value[turn.id]
        ) {
          return
        }
        startBlockPlayback(sid, turn.id, candidate.index, candidate.speechSegments)
      }
    }
  }

  function togglePlayPause() {
    if (!ttsEnabled.value) return
    if (isPlaying.value) {
      // 中间段落暂停：游标不变，进入待命态，但保留当前音频句柄以支持无损续播
      isPlaying.value = false
      isPaused.value = false
      pausedInPlace = true
      if (usingSystemTTS.value) speechPlayer.pause()
      else audioPlayer.pause()
      flushPendingSessionJump()
      return
    }
    const sid = selectedSessionId.value
    if (!sid) return
    // 若游标停留在当前会话中间段落，优先无损恢复当前已加载音频，否则从该段落重播
    if (playCursor.value && playCursor.value.sessionId === sid) {
      if (pausedInPlace) {
        pausedInPlace = false
        isPlaying.value = true
        autoplayBlocked.value = false
        if (usingSystemTTS.value) speechPlayer.resume(volume.value)
        else void audioPlayer.resume()
        return
      }
      playBlock(sid, playCursor.value.turnId, playCursor.value.blockIndex)
      return
    }
    // 游标在末尾：仅针对最后一张卡片（有正文播正文；运行中仅有摘要则播摘要；不回退播上一条历史卡片）
    const turns = turnsBySession.value[sid] || []
    const lastTurn = turns[turns.length - 1]
    if (!lastTurn) return
    const blocks = getBlocksForTurn(lastTurn)
    const firstContent = blocks.find(b => b.section === 'content' && b.playable)
    if (firstContent) {
      startBlockPlayback(sid, lastTurn.id, firstContent.index, firstContent.speechSegments)
      return
    }
    if (lastTurn.status === 'running') {
      const firstThinking = blocks.find(b => b.section === 'thinking' && b.playable)
      if (firstThinking) {
        startBlockPlayback(sid, lastTurn.id, firstThinking.index, firstThinking.speechSegments)
      }
    }
  }

  function playPrev() {
    const sid = selectedSessionId.value
    if (!sid || !ttsEnabled.value) return
    // 游标指向末尾时点击上一条：播放最后一条可读段落
    if (!playCursor.value || playCursor.value.sessionId !== sid) {
      const refs = listPlayableBlocks(sid)
      const last = refs[refs.length - 1]
      if (last) startBlockPlayback(last.sessionId, last.turn.id, last.block.index, last.block.speechSegments)
      return
    }
    const prev = findPrevPlayableBlock(playCursor.value)
    if (prev) {
      startBlockPlayback(prev.sessionId, prev.turn.id, prev.block.index, prev.block.speechSegments)
    }
  }

  function playNext() {
    const sid = selectedSessionId.value
    if (!sid || !ttsEnabled.value) return
    // 游标在末尾时不可点
    if (!playCursor.value || playCursor.value.sessionId !== sid) return
    const next = findNextPlayableBlock(playCursor.value)
    if (next) {
      startBlockPlayback(next.sessionId, next.turn.id, next.block.index, next.block.speechSegments)
    }
  }

  // --- 本地思考摘要逐段并发翻译与按需预热倒计时状态机 ---
  const showToolDiffDetailsKey = 'agy-remote.showToolDiffDetails'
  const showToolDiffDetails = ref<boolean>(
    (() => {
      try {
        return localStorage.getItem(showToolDiffDetailsKey) === '1'
      } catch {
        return false
      }
    })(),
  )
  function setShowToolDiffDetails(enabled: boolean) {
    showToolDiffDetails.value = enabled
    try {
      localStorage.setItem(showToolDiffDetailsKey, enabled ? '1' : '0')
    } catch {
      // ignore
    }
  }

  const autoReloadOnServerUpdateKey = 'agy-remote.autoReloadOnServerUpdate'
  const autoReloadOnServerUpdate = ref<boolean>(
    (() => {
      try {
        const raw = localStorage.getItem(autoReloadOnServerUpdateKey)
        return raw === null ? true : raw === '1'
      } catch {
        return true
      }
    })(),
  )
  function setAutoReloadOnServerUpdate(enabled: boolean) {
    autoReloadOnServerUpdate.value = enabled
    try {
      localStorage.setItem(autoReloadOnServerUpdateKey, enabled ? '1' : '0')
    } catch {
      // ignore
    }
  }
  function flushDraftsAndReload() {
    window.dispatchEvent(new CustomEvent('agy:flush-drafts'))
    window.location.reload()
  }

  const thinkingTranslations = ref<Record<number, string>>({})
  const translatingTurnIds = ref<Set<number>>(new Set())
  const translatedSourceByTurnId = new Map<number, string>()
  const translatedSegmentsByTurnId = new Map<number, Map<string, string>>()
  const translatingSegmentKeys = new Set<string>()
  const translationControllers = new Map<number, AbortController>()
  // 刷新后默认未加载，首条消息发送触发「查状态 -> 确认未加载再预热 -> 查状态按预计卸载时间倒计时」
  let translateModelLoaded = false
  let translateWarming = false
  let translateUnloadTimer: number | undefined

  function scheduleTranslateUnloadReset(seconds: number | null | undefined) {
    window.clearTimeout(translateUnloadTimer)
    translateUnloadTimer = undefined
    const delaySec = typeof seconds === 'number' && Number.isFinite(seconds) && seconds > 0 ? seconds : 120
    translateUnloadTimer = window.setTimeout(() => {
      // 超时后仅重置加载状态，不在定时器里主动预热，等待下次发送消息再触发
      translateModelLoaded = false
      translateUnloadTimer = undefined
    }, Math.ceil(delaySec * 1000))
  }

  async function ensureTranslatePrewarmed() {
    if (!settings.value.translate_non_zh_summary || !settings.value.prewarm_translate_on_send) return
    if (translateModelLoaded || translateWarming) return
    translateWarming = true
    try {
      const st = await api.getTranslateStatus()
      if (!st.enabled || !st.online) return
      if (st.state === 'ready') {
        translateModelLoaded = true
        scheduleTranslateUnloadReset(st.unload_in_seconds ?? st.idle_timeout_seconds)
        return
      }
      if (st.state === 'loading') {
        translateModelLoaded = true
        scheduleTranslateUnloadReset(st.idle_timeout_seconds)
        return
      }
      // 确认未加载后触发预热，随后再获取一次状态启动卸载倒计时
      await api.warmupTranslate()
      const after = await api.getTranslateStatus().catch(() => null)
      translateModelLoaded = true
      scheduleTranslateUnloadReset(after?.unload_in_seconds ?? after?.idle_timeout_seconds ?? st.idle_timeout_seconds)
    } catch {
      // 预热失败静默降级，不干扰发消息
    } finally {
      translateWarming = false
    }
  }

  function rebuildTurnThinkingTranslation(turn: StoredTurn) {
    const segMap = translatedSegmentsByTurnId.get(turn.id)
    if (!segMap || segMap.size === 0) return
    const paragraphs = turn.thinking_text
      .trim()
      .split(/\n{2,}/)
      .map(s => s.trim())
      .filter(Boolean)
    if (!paragraphs.length) return
    const merged = paragraphs.map(p => segMap.get(p) ?? p).join('\n\n')
    thinkingTranslations.value = { ...thinkingTranslations.value, [turn.id]: merged }
  }

  async function translateThinking(turn: StoredTurn) {
    if (!settings.value.translate_non_zh_summary) return
    const source = turn.thinking_text.trim()
    if (!source) return
    const allParagraphs = source
      .split(/\n{2,}/)
      .map(s => s.trim())
      .filter(Boolean)
    if (!allParagraphs.length) return

    const isStillStreamingOnlyThinking =
      turn.status === 'running' && !turn.response_text?.trim()
    const closedParagraphs = isStillStreamingOnlyThinking
      ? allParagraphs.slice(0, -1)
      : allParagraphs
    if (!closedParagraphs.length) return

    let segMap = translatedSegmentsByTurnId.get(turn.id)
    if (!segMap) {
      segMap = new Map<string, string>()
      translatedSegmentsByTurnId.set(turn.id, segMap)
    }

    // 筛选出尚未翻译且未在途的英文已闭合段落，按顺序并发发起请求
    const toTranslate: string[] = []
    for (const seg of closedParagraphs) {
      if (!/[a-zA-Z]{3,}/.test(seg)) continue
      if (segMap.has(seg)) continue
      const key = `${turn.id}:${seg}`
      if (translatingSegmentKeys.has(key)) continue
      translatingSegmentKeys.add(key)
      toTranslate.push(seg)
    }
    if (!toTranslate.length) {
      if (segMap.size > 0) rebuildTurnThinkingTranslation(turn)
      return
    }

    let controller = translationControllers.get(turn.id)
    if (!controller || controller.signal.aborted) {
      controller = new AbortController()
      translationControllers.set(turn.id, controller)
    }
    const signal = controller.signal
    translatingTurnIds.value = new Set([...translatingTurnIds.value, turn.id])

    await Promise.all(
      toTranslate.map(async (seg) => {
        const key = `${turn.id}:${seg}`
        try {
          const result = await api.translateText({ text: seg, target_lang: 'zh' }, signal)
          if (!signal.aborted && settings.value.translate_non_zh_summary) {
            segMap!.set(seg, result.translation)
            const latest = turnsBySession.value[turn.session_id]?.find(t => t.id === turn.id) ?? turn
            rebuildTurnThinkingTranslation(latest)
            translatedSourceByTurnId.set(turn.id, latest.thinking_text.trim())
            // 译文到达后若当前处于末尾待命，自动续播中文摘要
            handleTurnPlaybackProgress(latest)
          }
        } catch (error) {
          if (!signal.aborted) console.warn('本地思考摘要段落翻译失败', error)
        } finally {
          translatingSegmentKeys.delete(key)
        }
      }),
    )

    const hasRemainingForTurn = Array.from(translatingSegmentKeys).some(k => k.startsWith(`${turn.id}:`))
    if (!hasRemainingForTurn) {
      const pending = new Set(translatingTurnIds.value)
      pending.delete(turn.id)
      translatingTurnIds.value = pending
      if (translationControllers.get(turn.id)?.signal === signal) {
        translationControllers.delete(turn.id)
      }
    }
  }

  watch(() => settings.value.translate_non_zh_summary, enabled => {
    if (!enabled) {
      translationControllers.forEach(controller => controller.abort())
    }
  })
  watch(ttsEnabled, enabled => { if (!enabled) stopPlayback(true) })

  function setMaxExtraSplits(n: number) {
    maxExtraSplits.value = Math.max(0, n)
  }

  function addToSplit(sessionId: string) {
    if (!splitSessionIds.value.includes(sessionId)) {
      const next = [...splitSessionIds.value, sessionId]
      splitSessionIds.value = next
      saveSplitIds(next)
    }
    if (selectedSessionId.value === sessionId) {
      const fallback = sessions.value.find(
        s => s.session_id !== sessionId && !activeSplitIds.value.includes(s.session_id),
      )
      if (fallback) selectedSessionId.value = fallback.session_id
    }
  }

  function removeFromSplit(sessionId: string) {
    const next = splitSessionIds.value.filter(id => id !== sessionId)
    splitSessionIds.value = next
    saveSplitIds(next)
  }

  function dismissErrorBanner() {
    errorMessage.value = ''
  }

  function reportError(source: string, error: unknown, options?: { sync?: boolean }) {
    const errObj = error as { status?: number; code?: string; message?: string } | null
    let message = error instanceof Error ? error.message : String(error)
    if (errObj?.status === 503 && message === 'service_draining') {
      serviceState.value = 'draining'
      message = '服务正在优雅退出，暂不可发起新任务'
    } else if (errObj?.code === 'TIMEOUT') {
      message = `请求超时（${source}）：${message}`
    }
    errorMessage.value = message
    pushNotification('error', selectedSessionId.value || '', `错误 · ${source}`, message)
    localErrors.value = [
      {
        id: localErrSeq--,
        level: 'error',
        source,
        message,
        unread: true,
        created_at: new Date().toISOString(),
      },
      ...localErrors.value,
    ].slice(0, 100)
    unreadErrorCount.value += 1
    if (options?.sync) {
      void syncSnapshot()
    }
  }

  function upsertSessionLocal(next: SessionRuntimeView) {
    const idx = sessions.value.findIndex(s => s.session_id === next.session_id)
    if (idx >= 0) {
      const list = [...sessions.value]
      list[idx] = { ...list[idx], ...next }
      sessions.value = list
    } else {
      sessions.value = [next, ...sessions.value]
    }
    if (!selectedSessionId.value && next.session_id && !activeSplitIds.value.includes(next.session_id)) {
      selectedSessionId.value = next.session_id
    }
  }

  function removeSessionLocal(sessionId: string) {
    if (playCursor.value?.sessionId === sessionId) stopPlayback(true)
    autoPlayedBlockKeys.delete(sessionId)
    for (const turn of turnsBySession.value[sessionId] || []) {
      translationControllers.get(turn.id)?.abort()
      translatedSourceByTurnId.delete(turn.id)
      const translations = { ...thinkingTranslations.value }
      delete translations[turn.id]
      thinkingTranslations.value = translations
    }
    sessions.value = sessions.value.filter(s => s.session_id !== sessionId)
    removeFromSplit(sessionId)
    pendingApprovals.value = pendingApprovals.value.filter(a => a.session_id !== sessionId)
    if (selectedSessionId.value === sessionId) {
      selectedSessionId.value = sessions.value[0]?.session_id ?? null
    }
  }

  function upsertTurnLocal(turn: StoredTurn) {
    const sid = turn.session_id
    const list = [...(turnsBySession.value[sid] || [])]
    const idx = list.findIndex(t => t.turn_index === turn.turn_index)
    if (idx >= 0) {
      const prev = list[idx]
      const isStaleInitial =
        turn.status === 'running' &&
        !turn.response_text &&
        !turn.thinking_text &&
        turn.plan_steps.length === 0 &&
        (prev.status !== 'running' ||
          Boolean(prev.response_text) ||
          Boolean(prev.thinking_text) ||
          prev.plan_steps.length > 0)
      if (isStaleInitial) return
      if (prev.thinking_text !== turn.thinking_text) {
        // 保留已翻译段落，仅按新段落结构增量重建译文，避免摘要在中英文之间闪回
        rebuildTurnThinkingTranslation(turn)
      }
      list[idx] = turn
    } else {
      list.push(turn)
      list.sort((a, b) => a.turn_index - b.turn_index)
    }
    turnsBySession.value = { ...turnsBySession.value, [sid]: list }
  }

  function enqueueApprovalLocal(record: PendingApprovalRecord) {
    const exists = pendingApprovals.value.some(
      a => a.session_id === record.session_id && String(a.request_id) === String(record.request_id),
    )
    if (!exists) {
      pendingApprovals.value = [...pendingApprovals.value, record]
      const sess = sessions.value.find(s => s.session_id === record.session_id)
      if (settings.value.approval_sound_enabled && sess?.approval_sound !== false) {
        void playApprovalChime()
      }
    }
  }

  function removeApprovalLocal(sessionId: string, requestId: string | number) {
    pendingApprovals.value = pendingApprovals.value.filter(
      a => !(a.session_id === sessionId && String(a.request_id) === String(requestId)),
    )
  }

  async function syncSnapshot(targetSessionId?: string | null) {
    try {
      const sid = targetSessionId ?? selectedSessionId.value
      const data = await api.getSnapshot(sid, 5)
      if (data.service_state) serviceState.value = data.service_state
      if (typeof data.agy_version === 'string' && data.agy_version.trim()) {
        agyVersion.value = data.agy_version.trim()
      }
      const bid = data.build_id || ''
      if (bid) {
        if (!initialBuildId) initialBuildId = bid
        else if (initialBuildId !== bid) {
          serverUpdated.value = true
          if (autoReloadOnServerUpdate.value) {
            flushDraftsAndReload()
            return
          }
        }
      }

      const activeIds = new Set<string>()
      for (const raw of data.sessions || []) {
        const s = normalizeSession(raw)
        if (s.session_id) activeIds.add(s.session_id)
      }
      const mergedMap = new Map<string, SessionRuntimeView>()
      for (const raw of data.stored_sessions || []) {
        const s = normalizeSession(raw)
        if (s.session_id) {
          // 仅存于数据库而不在内存活跃表中的会话一律视为离线故障态（可一键重连或关闭）。
          const view = activeIds.has(s.session_id) ? s : { ...s, run_state: 'faulted' }
          mergedMap.set(s.session_id, view)
        }
      }
      for (const raw of data.sessions || []) {
        const s = normalizeSession(raw)
        if (s.session_id) {
          const prev = mergedMap.get(s.session_id)
          mergedMap.set(s.session_id, prev ? { ...prev, ...s } : s)
        }
      }
      const mergedList = Array.from(mergedMap.values())
      const localOrder = loadLocalTabOrder()
      if (localOrder.length > 0) {
        const orderMap = new Map(localOrder.map((id, i) => [id, i]))
        mergedList.sort((a, b) => {
          const ia = orderMap.get(a.session_id)
          const ib = orderMap.get(b.session_id)
          if (ia !== undefined && ib !== undefined) return ia - ib
          if (ia !== undefined) return -1
          if (ib !== undefined) return 1
          return 0
        })
      }
      sessions.value = mergedList

      const splitSet = new Set(activeSplitIds.value)
      const storedSid = loadLocalSelectedSessionId()
      const hasSession = (id: string | null) => Boolean(id && sessions.value.some(s => s.session_id === id))
      let activeSid =
        (hasSession(selectedSessionId.value) ? selectedSessionId.value : null) ??
        (hasSession(storedSid) ? storedSid : null) ??
        orderedSessions.value[0]?.session_id ??
        data.session_id ??
        sessions.value[0]?.session_id ??
        null
      if (activeSid && splitSet.has(activeSid)) {
        const nonSplit = orderedSessions.value.find(s => !splitSet.has(s.session_id))
        if (nonSplit) activeSid = nonSplit.session_id
      }
      selectedSessionId.value = activeSid
      saveLocalSelectedSessionId(activeSid)

      if (data.session_id && Array.isArray(data.turns)) {
        turnsBySession.value = { ...turnsBySession.value, [data.session_id]: data.turns }
        hasMoreBySession.value = { ...hasMoreBySession.value, [data.session_id]: Boolean(data.has_more) }
        totalTurnsBySession.value = { ...totalTurnsBySession.value, [data.session_id]: Number(data.total || 0) }
        markAllCurrentBlocksSeen(data.session_id)
      }

      // 若左侧主面板回退到了非 data.session_id 的会话，或右侧分屏会话尚未加载轮次，并发补载
      const toLoad = new Set<string>()
      if (activeSid && activeSid !== data.session_id && !turnsBySession.value[activeSid]?.length) {
        toLoad.add(activeSid)
      }
      for (const splitSid of activeSplitIds.value) {
        if (splitSid !== data.session_id && !turnsBySession.value[splitSid]?.length) {
          toLoad.add(splitSid)
        }
      }
      if (toLoad.size > 0) {
        void Promise.all(Array.from(toLoad).map(id => loadTurns(id, 5)))
      }

      if (Array.isArray(data.approvals)) {
        pendingApprovals.value = data.approvals
      }
      if (data.settings && typeof data.settings === 'object') {
        settings.value = { ...DEFAULT_SETTINGS, ...data.settings }
      }
      if (data.swarm_statuses && typeof data.swarm_statuses === 'object') {
        swarmStatuses.value = { ...swarmStatuses.value, ...data.swarm_statuses }
      }
      unreadErrorCount.value =
        (data.unread_error_count ?? 0) + localErrors.value.filter(e => e.unread).length
    } catch (err) {
      reportError('snapshot', err)
    }
  }

  async function selectSession(sessionId: string) {
    if (activeSplitIds.value.includes(sessionId)) {
      await loadTurns(sessionId, 5)
      return
    }
    const changed = selectedSessionId.value !== sessionId
    if (changed) {
      // 切换会话：若正在播放则暂停播放，且游标始终指向新聚焦会话末尾
      stopPlayback(true)
      selectedSessionId.value = sessionId
      saveLocalSelectedSessionId(sessionId)
    }
    await loadTurns(sessionId, 5)
  }

  async function loadTurns(sessionId: string, limit = 5) {
    try {
      const res = await api.listTurns(sessionId, limit)
      turnsBySession.value = { ...turnsBySession.value, [sessionId]: res.turns }
      hasMoreBySession.value = { ...hasMoreBySession.value, [sessionId]: res.has_more }
      totalTurnsBySession.value = { ...totalTurnsBySession.value, [sessionId]: res.total }
      markAllCurrentBlocksSeen(sessionId)
    } catch (err) {
      reportError('load_turns', err)
    }
  }

  async function loadOneMoreTurn(sessionId: string): Promise<boolean> {
    if (!hasMoreBySession.value[sessionId]) return false
    const current = turnsBySession.value[sessionId] || []
    const minIndex = current.length ? Math.min(...current.map(t => t.turn_index)) : undefined
    if (minIndex === undefined || minIndex <= 0) {
      hasMoreBySession.value = { ...hasMoreBySession.value, [sessionId]: false }
      return false
    }
    try {
      const res = await api.listTurns(sessionId, 1, minIndex)
      if (res.turns.length > 0) {
        const dedup = new Map<number, StoredTurn>()
        for (const t of [...res.turns, ...current]) dedup.set(t.turn_index, t)
        const sorted = Array.from(dedup.values()).sort((a, b) => a.turn_index - b.turn_index)
        turnsBySession.value = { ...turnsBySession.value, [sessionId]: sorted }
      }
      hasMoreBySession.value = { ...hasMoreBySession.value, [sessionId]: res.has_more }
      totalTurnsBySession.value = { ...totalTurnsBySession.value, [sessionId]: res.total }
      return res.turns.length > 0
    } catch (err) {
      reportError('load_more_turn', err)
      return false
    }
  }

  async function refreshProjects() {
    try {
      projects.value = await api.listProjects()
    } catch (err) {
      reportError('projects', err)
    }
  }

  async function refreshTTS() {
    const generation = ++ttsRefreshGeneration
    if (usingSystemTTS.value) {
      voices.value = listSystemTTSVoices()
      const supported = isSystemTTSSupported()
      ttsStatus.value = { enabled: supported, online: supported, base_url: 'system', source_dir: '', error: '' }
      return
    }
    try {
      const [status, availableVoices] = await Promise.all([api.getTTSStatus(), api.listTTSVoices()])
      if (generation !== ttsRefreshGeneration || disposed) return
      ttsStatus.value = status
      voices.value = availableVoices
      if (pcTtsSwitch.value && !status.online) {
        failPcTts(new Error(status.error || 'TTS 服务离线'))
      } else pcTtsConnState.value = pcTtsSwitch.value ? 'connected' : 'off'
      window.clearTimeout(pcTtsTimer)
    } catch (error) {
      if (generation !== ttsRefreshGeneration || disposed) return
      if (pcTtsSwitch.value) failPcTts(error)
      else pcTtsConnState.value = 'off'
    }
  }

  async function refreshQuota(force = false) {
    refreshingQuota.value = true
    try {
      const res = await api.getQuota(force)
      lastQuotaRefreshAt = Date.now()
      fallbackQuota.value = res.quota
      if (res.session_quotas) sessionQuotas.value = res.session_quotas
      if (res.error) {
        reportError('quota', new Error(res.error))
      }
    } catch (err) {
      reportError('quota', err)
    } finally {
      refreshingQuota.value = false
    }
  }

  async function refreshErrors(level?: string) {
    try {
      const data = await api.listErrors(level, 100)
      backendErrors.value = data.errors ?? []
      unreadErrorCount.value =
        (data.unread_count ?? 0) + localErrors.value.filter(e => e.unread).length
    } catch {
      // ignore
    }
  }

  async function ackErrors() {
    localErrors.value = localErrors.value.map(e => ({ ...e, unread: false }))
    unreadErrorCount.value = 0
    try {
      await api.ackErrors()
    } catch {
      // ignore
    }
  }

  async function clearErrors() {
    localErrors.value = []
    backendErrors.value = []
    unreadErrorCount.value = 0
    try {
      await api.clearErrors()
    } catch {
      // ignore
    }
  }

  async function updateSettings(patch: Partial<RemoteSettings>) {
    try {
      const updated = await api.patchSettings(patch)
      settings.value = { ...settings.value, ...updated }
    } catch (err) {
      reportError('settings', err)
    }
  }

  const undoingSessionId = ref<string | null>(null)
  const isUndoing = computed(() => Boolean(undoingSessionId.value))
  function isSessionUndoing(sessionId: string | null | undefined): boolean {
    return Boolean(sessionId && undoingSessionId.value === sessionId)
  }
  const inFlightLifecycleSids = new Set<string>()

  async function openSession(payload: {
    cwd: string
    session_id?: string
    sandbox?: boolean
    dangerously_skip_permissions?: boolean
    program?: string
    agent?: string
  }): Promise<SessionRuntimeView> {
    const sid = payload.session_id?.trim()
    if (sid && inFlightLifecycleSids.has(sid)) {
      const existing = sessions.value.find(s => s.session_id === sid)
      if (existing) return existing
      throw new Error('该会话正在重连或加载中，请勿重复操作')
    }
    if (sid) inFlightLifecycleSids.add(sid)
    try {
      const res = await api.openAcpSession(payload)
      const view = normalizeSession(res.session)
      upsertSessionLocal(view)
      // 已在右侧分屏固定的会话重连/打开时，不覆盖左侧主面板焦点
      if (!activeSplitIds.value.includes(view.session_id)) {
        selectedSessionId.value = view.session_id
      }
      await loadTurns(view.session_id, 5)
      errorMessage.value = ''
      return view
    } catch (err) {
      reportError('open_session', err)
      throw err
    } finally {
      if (sid) inFlightLifecycleSids.delete(sid)
    }
  }

  async function reconnectSession(sessionId: string): Promise<boolean> {
    const sess = sessions.value.find(s => s.session_id === sessionId)
    if (!sess) return false
    try {
      await openSession({
        cwd: sess.cwd,
        session_id: sess.session_id,
        sandbox: sess.sandbox,
        dangerously_skip_permissions: sess.skip_permissions,
      })
      return true
    } catch {
      return false
    }
  }

  async function sendPrompt(
    sessionId: string,
    text: string,
    images: { data: string; mime_type: string }[] = [],
    inputKind?: 'text' | 'command' | 'shell',
  ): Promise<boolean> {
    // 发送新消息时视为上一条已阅读：立即停止当前播放并将游标归位到末尾
    if (playCursor.value?.sessionId === sessionId || isPlaying.value) {
      stopPlayback(true)
    }
    // 仅在发送消息时按需触发翻译模型预热（不阻塞发消息主链路）
    void ensureTranslatePrewarmed()
    const next = new Set(sendingSessionIds.value)
    next.add(sessionId)
    sendingSessionIds.value = next
    try {
      const res = await api.sendPrompt(sessionId, {
        text,
        images,
        input_kind: inputKind,
        include_tool_details: showToolDiffDetails.value,
      })
      upsertTurnLocal(res.turn)
      errorMessage.value = ''
      return true
    } catch (err) {
      reportError('send_prompt', err, { sync: true })
      return false
    } finally {
      const cleaned = new Set(sendingSessionIds.value)
      cleaned.delete(sessionId)
      sendingSessionIds.value = cleaned
    }
  }

  async function executeReadonlyShell(sessionId: string, command: string): Promise<boolean> {
    try {
      const res = await api.runReadonlyShell(sessionId, command)
      const card: ShellCardItem = {
        id: `shell-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
        session_id: sessionId,
        command: res.command,
        exit_code: res.exit_code,
        stdout: res.stdout,
        stderr: res.stderr,
        duration_ms: res.duration_ms,
        created_at: new Date().toISOString(),
      }
      const list = [...(shellCardsBySession.value[sessionId] || []), card]
      shellCardsBySession.value = { ...shellCardsBySession.value, [sessionId]: list }
      errorMessage.value = ''
      return true
    } catch (err) {
      reportError('shell', err)
      return false
    }
  }

  async function cancelSession(sessionId: string): Promise<boolean> {
    const next = new Set(stoppingSessionIds.value)
    next.add(sessionId)
    stoppingSessionIds.value = next
    try {
      await api.cancelAcpSession(sessionId)
      return true
    } catch (err) {
      reportError('cancel_session', err, { sync: true })
      return false
    } finally {
      const cleaned = new Set(stoppingSessionIds.value)
      cleaned.delete(sessionId)
      stoppingSessionIds.value = cleaned
    }
  }

  async function setSessionMode(sessionId: string, modeId: string): Promise<boolean> {
    try {
      const res = await api.setAcpMode(sessionId, modeId)
      if (res.session) upsertSessionLocal(normalizeSession(res.session))
      return true
    } catch (err) {
      reportError('set_mode', err, { sync: true })
      return false
    }
  }

  async function setConfigOption(
    sessionId: string,
    configId: string,
    value: string,
  ): Promise<boolean> {
    try {
      const res = await api.setAcpConfigOption(sessionId, configId, value)
      const idx = sessions.value.findIndex(s => s.session_id === sessionId)
      if (idx >= 0) {
        const next = { ...sessions.value[idx], config_options: res.config_options }
        const mOpt = res.config_options.find(o => o.id === 'model')
        if (mOpt) next.model_id = mOpt.currentValue || mOpt.current_value || next.model_id
        const modeOpt = res.config_options.find(o => o.id === 'mode')
        if (modeOpt) next.mode_id = modeOpt.currentValue || modeOpt.current_value || next.mode_id
        upsertSessionLocal(next)
      }
      return true
    } catch (err) {
      reportError('set_config', err, { sync: true })
      return false
    }
  }

  async function restartSession(
    sessionId: string,
    payload: { sandbox: boolean; dangerously_skip_permissions: boolean },
  ): Promise<boolean> {
    const nextSet = new Set(restartingSessionIds.value)
    nextSet.add(sessionId)
    restartingSessionIds.value = nextSet
    try {
      const res = await api.restartAcpSession(sessionId, payload)
      upsertSessionLocal(normalizeSession(res.session))
      return true
    } catch (err) {
      // 重启失败时将本地状态标为 faulted 以便用户点击「重新连接会话」
      const idx = sessions.value.findIndex(s => s.session_id === sessionId)
      if (idx >= 0) {
        upsertSessionLocal({ ...sessions.value[idx], run_state: 'faulted' })
      }
      reportError('restart_session', err)
      return false
    } finally {
      const cleaned = new Set(restartingSessionIds.value)
      cleaned.delete(sessionId)
      restartingSessionIds.value = cleaned
    }
  }

  async function stopSession(sessionId: string): Promise<boolean> {
    try {
      await api.stopAcpSession(sessionId)
      const idx = sessions.value.findIndex(s => s.session_id === sessionId)
      if (idx >= 0 && sessions.value[idx]) {
        upsertSessionLocal({ ...sessions.value[idx], run_state: 'faulted' })
      }
      return true
    } catch (err) {
      reportError('stop_session', err, { sync: true })
      return false
    }
  }

  async function closeSession(sessionId: string): Promise<boolean> {
    try {
      await api.closeAcpSession(sessionId)
      removeSessionLocal(sessionId)
      return true
    } catch (err) {
      reportError('close_session', err, { sync: true })
      return false
    }
  }

  async function deleteSession(sessionId: string): Promise<boolean> {
    try {
      await api.deleteSession(sessionId)
      removeSessionLocal(sessionId)
      return true
    } catch (err) {
      reportError('delete_session', err)
      return false
    }
  }

  async function patchSession(
    sessionId: string,
    patch: { title?: string; pinned?: boolean; auto_play?: boolean; approval_sound?: boolean },
  ): Promise<boolean> {
    try {
      const res = await api.patchSession(sessionId, patch)
      if (res.session) upsertSessionLocal(normalizeSession(res.session))
      return true
    } catch (err) {
      reportError('patch_session', err)
      return false
    }
  }

  const SELECTED_SESSION_STORAGE_KEY = 'agy-remote.selectedSessionId.v1'
  function loadLocalSelectedSessionId(): string | null {
    try {
      return localStorage.getItem(SELECTED_SESSION_STORAGE_KEY) || null
    } catch {
      return null
    }
  }
  function saveLocalSelectedSessionId(sid: string | null) {
    try {
      if (sid) localStorage.setItem(SELECTED_SESSION_STORAGE_KEY, sid)
      else localStorage.removeItem(SELECTED_SESSION_STORAGE_KEY)
    } catch {
      // ignore
    }
  }

  const TAB_ORDER_STORAGE_KEY = 'agy-remote.tabOrder.v1'
  function loadLocalTabOrder(): string[] {
    try {
      const raw = localStorage.getItem(TAB_ORDER_STORAGE_KEY)
      if (!raw) return []
      const parsed = JSON.parse(raw)
      return Array.isArray(parsed) ? parsed.filter((x): x is string => typeof x === 'string') : []
    } catch {
      return []
    }
  }
  function saveLocalTabOrder(ids: string[]) {
    try {
      localStorage.setItem(TAB_ORDER_STORAGE_KEY, JSON.stringify(ids))
    } catch {
      // ignore
    }
  }

  async function reorderSessions(orderedIds: string[]): Promise<boolean> {
    // 标签排序仅在本端持久化，不跨端同步
    const order = new Map(orderedIds.map((id, i) => [id, i]))
    sessions.value = [...sessions.value].sort(
      (a, b) => (order.get(a.session_id) ?? 9999) - (order.get(b.session_id) ?? 9999),
    )
    saveLocalTabOrder(sessions.value.map(s => s.session_id))
    return true
  }

  /** 将收到新消息的未固定会话移至所有固定标签之后、第一个未固定标签之前（仅本端生效）。 */
  function promoteSessionLocally(sessionId: string) {
    const target = sessions.value.find(s => s.session_id === sessionId)
    if (!target || target.pinned) return
    const pinnedList = sessions.value.filter(s => s.pinned)
    const unpinnedOthers = sessions.value.filter(s => !s.pinned && s.session_id !== sessionId)
    sessions.value = [...pinnedList, target, ...unpinnedOthers]
    saveLocalTabOrder(sessions.value.map(s => s.session_id))
  }

  async function undoLastTurn(sessionId: string): Promise<string | null> {
    if (inFlightLifecycleSids.has(sessionId)) {
      errorMessage.value = '该会话正在重连或回滚中，请稍候'
      return null
    }
    const turns = turnsBySession.value[sessionId] || []
    if (turns.length <= 1) {
      errorMessage.value = '会话仅剩 1 个轮次，禁止执行回滚（/undo）'
      return null
    }
    inFlightLifecycleSids.add(sessionId)
    undoingSessionId.value = sessionId
    try {
      const res = await api.undoAcpSession(sessionId)
      await syncSnapshot()
      await loadTurns(sessionId)
      return res.restored_text ?? ''
    } catch (err) {
      reportError('undo_session', err, { sync: true })
      return null
    } finally {
      inFlightLifecycleSids.delete(sessionId)
      if (undoingSessionId.value === sessionId) undoingSessionId.value = null
    }
  }

  async function respondApproval(
    sessionId: string,
    requestId: string | number,
    optionId: string,
    scope?: 'once' | 'session' | 'global',
  ): Promise<boolean> {
    if (String(requestId).startsWith('test-approval-')) {
      removeApprovalLocal(sessionId, requestId)
      return true
    }
    try {
      await api.respondAcpApproval(sessionId, requestId, optionId, scope)
      removeApprovalLocal(sessionId, requestId)
      return true
    } catch (err) {
      const status = (err as { status?: number } | null)?.status
      // 全局授权写入冲突（409）时不自动移除审批弹窗，保留给用户提示与重试机会
      if (status === 409 && scope !== 'global') {
        removeApprovalLocal(sessionId, requestId)
        void syncSnapshot()
        return true
      }
      reportError('respond_approval', err, { sync: scope !== 'global' })
      return false
    }
  }

  function receiveWsEvent(event: AcpWsEvent) {
    switch (event.type) {
      case 'service_state_changed':
        serviceState.value = event.data.service_state
        break
      case 'session_snapshot':
      case 'session_updated': {
        const view = normalizeSession(event.data)
        // 不再仅凭 closing 状态移除标签（重连/回滚期间旧 Actor 退出也会广播 closing），
        // 仅由明确的 session_deleted 事件或主动关闭接口移除标签。
        upsertSessionLocal(view)
        break
      }
      case 'session_deleted':
        removeSessionLocal(event.data.session_id)
        if (splitSessionIds.value.includes(event.data.session_id)) {
          removeFromSplit(event.data.session_id)
        }
        break
      case 'sessions_reordered':
        // 标签排序各端独立，不强制覆盖本端顺序
        break
      case 'settings_updated':
        settings.value = { ...settings.value, ...event.data }
        break
      case 'error_logs_updated':
        unreadErrorCount.value =
          event.data.unread_count + localErrors.value.filter(e => e.unread).length
        break
      case 'turn_started':
      case 'turn_created':
      case 'turn_updated':
      case 'turn_finished': {
        const prevTurn = (turnsBySession.value[event.data.session_id] || []).find(
          t => t.turn_index === event.data.turn_index,
        )
        upsertTurnLocal(event.data)
        const arrSeq = (latestArrivedTurn.value?.seq ?? 0) + 1
        latestArrivedTurn.value = {
          sessionId: event.data.session_id,
          turnId: event.data.id,
          seq: arrSeq,
        }
        handleTurnPlaybackProgress(event.data, prevTurn?.status)
        if (event.type === 'turn_updated') {
          void translateThinking(event.data)
        }
        if (event.type === 'turn_finished') {
          void translateThinking(event.data)
          const isAssistantReply =
            event.data.status === 'done' && Boolean(event.data.response_text?.trim())
          if (isAssistantReply) {
            const uText = event.data.user_text?.trim() || ''
            if (/(?:^|\n)\[QA\](?:\s|$)/.test(uText)) {
              qaUnreadBySession.value = {
                ...qaUnreadBySession.value,
                [event.data.session_id]: true,
              }
            }
            if (settings.value.auto_promote_new_message_tab) {
              promoteSessionLocally(event.data.session_id)
            }
            const isBackground =
              event.data.session_id !== selectedSessionId.value &&
              !activeSplitIds.value.includes(event.data.session_id)
            if (isBackground) {
              const sess = sessions.value.find(s => s.session_id === event.data.session_id)
              pushNotification(
                'message',
                event.data.session_id,
                sess?.title || sess?.cwd.split('/').pop() || '后台会话回复',
                event.data.response_text.trim().slice(0, 140),
              )
              tryAutoSwitchSession(event.data.session_id)
            }
          }
          if (Date.now() - lastQuotaRefreshAt >= 60_000) {
            void refreshQuota()
          }
        }
        break
      }
      case 'approval_requested':
        enqueueApprovalLocal(event.data)
        if (
          event.data.session_id !== selectedSessionId.value &&
          !activeSplitIds.value.includes(event.data.session_id)
        ) {
          pushNotification(
            'approval',
            event.data.session_id,
            `[需审批] ${event.data.tool_name || '操作确认'}`,
            event.data.title || '有新的权限审批请求',
          )
          tryAutoSwitchSession(event.data.session_id)
        }
        break
      case 'approval_resolved':
        removeApprovalLocal(event.data.session_id, event.data.request_id)
        break
      case 'session_config_updated': {
        const idx = sessions.value.findIndex(s => s.session_id === event.data.session_id)
        if (idx >= 0) {
          upsertSessionLocal({
            ...sessions.value[idx],
            mode_id: event.data.mode_id,
            model_id: event.data.model_id,
            config_options: event.data.config_options,
          })
        }
        break
      }
      case 'session_commands_updated': {
        const idx = sessions.value.findIndex(s => s.session_id === event.data.session_id)
        if (idx >= 0) {
          upsertSessionLocal({
            ...sessions.value[idx],
            available_commands: event.data.commands,
          })
        }
        break
      }
      case 'session_usage_updated': {
        const idx = sessions.value.findIndex(s => s.session_id === event.data.session_id)
        if (idx >= 0) {
          upsertSessionLocal({
            ...sessions.value[idx],
            usage_used: event.data.used,
            usage_size: event.data.size,
          })
        }
        break
      }
      case 'extension_metadata_updated':
        if (event.data.kind === 'swarm') {
          swarmStatuses.value = {
            ...swarmStatuses.value,
            [event.data.session_id]: event.data.payload as SwarmStatus,
          }
        }
        break
    }
  }

  function connectWs() {
    if (disposed) return
    if (ws) {
      ws.onopen = ws.onmessage = ws.onclose = ws.onerror = null
      try {
        ws.close()
      } catch {
        // ignore
      }
      ws = null
    }
    if (pingTimer) window.clearInterval(pingTimer)

    const socket = new WebSocket(buildWsUrl())
    ws = socket

    socket.onopen = () => {
      if (ws !== socket) return
      wsConnected.value = true
      wsDisconnectedAt = null
      wsReconnectExhausted.value = false
      void syncSnapshot()
      pingTimer = window.setInterval(() => {
        if (socket.readyState === WebSocket.OPEN) {
          socket.send('ping')
        }
      }, 25_000)
    }

    socket.onmessage = ev => {
      if (ws !== socket) return
      if (ev.data === 'pong') return
      try {
        const parsed = JSON.parse(String(ev.data)) as AcpWsEvent
        if (parsed && typeof parsed.type === 'string') {
          receiveWsEvent(parsed)
        }
      } catch {
        // ignore
      }
    }

    socket.onclose = () => {
      if (ws !== socket) return
      wsConnected.value = false
      if (pingTimer) {
        window.clearInterval(pingTimer)
        pingTimer = null
      }
      if (!disposed) {
        const now = Date.now()
        if (wsDisconnectedAt === null) wsDisconnectedAt = now
        const elapsed = now - wsDisconnectedAt
        if (elapsed < 60_000) {
          reconnectTimer = window.setTimeout(connectWs, 3_000)
        } else if (elapsed < 180_000) {
          reconnectTimer = window.setTimeout(connectWs, 15_000)
        } else {
          wsReconnectExhausted.value = true
        }
      }
    }

    socket.onerror = () => {
      try {
        socket.close()
      } catch {
        // ignore
      }
    }
  }

  function manualReconnectWs() {
    if (reconnectTimer) {
      window.clearTimeout(reconnectTimer)
      reconnectTimer = null
    }
    wsDisconnectedAt = null
    wsReconnectExhausted.value = false
    connectWs()
  }

  function onOnline() {
    if (!wsConnected.value) manualReconnectWs()
  }

  function onVoicesChanged() { if (usingSystemTTS.value) void refreshTTS() }

  async function init() {
    window.addEventListener('online', onOnline)
    if ('speechSynthesis' in window) window.speechSynthesis.addEventListener('voiceschanged', onVoicesChanged)
    await Promise.all([syncSnapshot(), refreshTTS(), refreshQuota()])
    connectWs()
    quotaTimer = window.setInterval(() => {
      if (wsConnected.value && !disposed) {
        void refreshQuota()
      }
    }, 120_000)
  }

  const approvalOpenTrigger = ref(0)
  const modalInteracting = ref(false)
  const approvalModalOpen = ref(false)
  const composerInteracting = ref(false)
  const composerFocused = ref(false)
  const pendingJumpSessionId = ref<string | null>(null)
  // 审批弹窗置于会话之上，仅在打开其他模态框时暂缓，不受文本框聚焦拦截
  const approvalModalSuppressed = computed(() => modalInteracting.value)
  const sendingMessage = computed(() => sendingSessionIds.value.size > 0)
  const stoppingSession = computed(() => stoppingSessionIds.value.size > 0)

  function isSessionSending(sessionId: string): boolean {
    return sendingSessionIds.value.has(sessionId)
  }

  function isSessionStopping(sessionId: string): boolean {
    return stoppingSessionIds.value.has(sessionId)
  }
  const loadingMoreTurns = ref(false)
  const notifications = ref<{ id: string; kind: string; sessionId: string; title: string; body: string }[]>([])
  const progress = ref({ currentTime: 0, duration: 0 })
  const latestArrivedTurn = ref<{ sessionId: string; turnId: number; seq: number } | null>(null)
  const activeApproval = computed<PendingApprovalRecord | null>(() => {
    const visible = new Set<string>(activeSplitIds.value)
    if (selectedSessionId.value) visible.add(selectedSessionId.value)
    return pendingApprovals.value.find(item => visible.has(item.session_id)) ?? null
  })
  const errorLogs = computed(() => errors.value)
  const quota = computed(() => currentQuota.value)

  function tryAutoSwitchSession(targetSessionId: string) {
    if (!settings.value.auto_switch_session) return
    if (!targetSessionId || targetSessionId === selectedSessionId.value) return
    // 分屏会话不参与自动跳转，由用户自行切换
    if (activeSplitIds.value.includes(targetSessionId)) return
    // 模态弹窗置于会话之上，此时暂缓跳转并在关闭后继续触发
    if (modalInteracting.value || approvalModalOpen.value) {
      pendingJumpSessionId.value = targetSessionId
      return
    }
    // 仅在当前会话未播放且未聚焦文本框时触发自动跳转
    if (isPlaying.value || composerFocused.value) return
    pendingJumpSessionId.value = null
    void selectSession(targetSessionId)
  }

  function flushPendingSessionJump() {
    const target = pendingJumpSessionId.value
    if (!target) return
    if (modalInteracting.value || approvalModalOpen.value) return
    if (!settings.value.auto_switch_session) {
      pendingJumpSessionId.value = null
      return
    }
    if (isPlaying.value || composerFocused.value) return
    pendingJumpSessionId.value = null
    if (
      target !== selectedSessionId.value &&
      !activeSplitIds.value.includes(target) &&
      sessions.value.some(s => s.session_id === target)
    ) {
      void selectSession(target)
    }
  }

  function pushNotification(kind: 'message' | 'approval' | 'error', sessionId: string, title: string, body: string) {
    const id = `notif-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`
    notifications.value = [{ id, kind, sessionId, title, body }, ...notifications.value].slice(0, 5)
    // 普通消息通知 15 秒后自动关闭；错误与审批通知不自动消失
    if (kind === 'message') {
      window.setTimeout(() => dismissNotification(id), 15_000)
    }
  }

  // 切换到对应会话（或分屏包含该会话）时，自动消除该会话的审批通知（此时审批弹窗会自动弹出）
  watch(
    () => [selectedSessionId.value, ...activeSplitIds.value],
    visibleIds => {
      const visibleSet = new Set(visibleIds.filter((id): id is string => Boolean(id)))
      if (!visibleSet.size) return
      notifications.value = notifications.value.filter(
        n => !(n.kind === 'approval' && visibleSet.has(n.sessionId)),
      )
    },
  )

  function setModalInteracting(open: boolean) {
    modalInteracting.value = open
    if (!open) flushPendingSessionJump()
  }
  function setApprovalModalOpen(open: boolean) {
    approvalModalOpen.value = open
    if (!open) flushPendingSessionJump()
  }
  function setComposerInteracting(interacting: boolean) {
    composerInteracting.value = interacting
  }
  function setComposerFocused(isFocused: boolean) {
    composerFocused.value = isFocused
  }
  function reopenApprovalModal(_sessionId?: string) {
    modalInteracting.value = false
    approvalOpenTrigger.value += 1
  }
  function dismissNotification(id: string) {
    notifications.value = notifications.value.filter(n => n.id !== id)
  }
  function openNotification(id: string) {
    const target = notifications.value.find(n => n.id === id)
    dismissNotification(id)
    if (target?.sessionId) {
      void selectSession(target.sessionId)
    }
  }
  function playCustomSegments(segments: string[]) { playSegments(segments) }
  async function tailServiceLogs(lines = 120) {
    return api.tailServiceLogs(lines)
  }
  async function uploadAndSendImages(sessionId: string, files: File[], text: string): Promise<boolean> {
    try {
      const uploaded = await api.uploadImages(sessionId, files)
      const imageLines = uploaded
        .map(item => item.path)
        .filter(Boolean)
        .map((path, idx) => `图片${idx + 1}: ${path}`)
      const combined = [...imageLines, text.trim()].filter(Boolean).join('\n')
      return await sendPrompt(sessionId, combined || '请查看图片')
    } catch (err) {
      reportError('upload_images', err)
      return false
    }
  }
  function isSessionRestarting(sessionId: string): boolean {
    return restartingSessionIds.value.has(sessionId)
  }
  function turnsForSession(sessionId: string): StoredTurn[] {
    return turnsBySession.value[sessionId] || []
  }
  function shellCardsForSession(sessionId: string): ShellCardItem[] {
    return shellCardsBySession.value[sessionId] || []
  }
  function toggleSessionAutoPlay(sessionId: string, enabled: boolean) {
    const next = { ...localSessionAutoPlay.value, [sessionId]: enabled }
    localSessionAutoPlay.value = next
    saveLocalSessionAutoPlay(next)
  }
  async function toggleSessionApprovalSound(sessionId: string, enabled: boolean) {
    await patchSession(sessionId, { approval_sound: enabled })
  }
  async function toggleSessionPin(sessionId: string, pinned: boolean) {
    await patchSession(sessionId, { pinned })
  }
  async function renameSession(sessionId: string, title: string) {
    await patchSession(sessionId, { title })
  }
  function pinToSplit(sessionId: string, _maxSplits?: number) {
    addToSplit(sessionId)
  }

  onScopeDispose(() => {
    disposed = true
    stopPlayback(true)
    window.clearTimeout(pcTtsTimer)
    window.clearTimeout(translateUnloadTimer)
    ttsRefreshGeneration++
    translationControllers.forEach(controller => controller.abort())
    window.removeEventListener('online', onOnline)
    if ('speechSynthesis' in window) window.speechSynthesis.removeEventListener('voiceschanged', onVoicesChanged)
    if (reconnectTimer) window.clearTimeout(reconnectTimer)
    if (pingTimer) window.clearInterval(pingTimer)
    if (quotaTimer) window.clearInterval(quotaTimer)
    if (ws) {
      try {
        ws.close()
      } catch {
        // ignore
      }
    }
  })

  const orderedSessions = computed(() => {
    const pendingSet = new Set(pendingApprovals.value.map(item => item.session_id))
    const pending: SessionRuntimeView[] = []
    const pinned: SessionRuntimeView[] = []
    const ready: SessionRuntimeView[] = []
    const disconnected: SessionRuntimeView[] = []
    const sortDisconnectedLast = !isServiceDraining.value && (wsConnected.value || !wsReconnectExhausted.value)
    for (const session of sessions.value) {
      if (pendingSet.has(session.session_id)) pending.push(session)
      else if (session.pinned) pinned.push(session)
      else if (sortDisconnectedLast && session.run_state === 'faulted') disconnected.push(session)
      else ready.push(session)
    }
    return [...pending, ...pinned, ...ready, ...disconnected]
  })

  function triggerLocalTest(kind: 'error' | 'notification' | 'permission', targetSid: string) {
    const sess = sessions.value.find(s => s.session_id === targetSid)
    const label = sess?.title || sess?.cwd.split('/').pop() || targetSid.slice(0, 8)
    if (kind === 'error') {
      pushNotification(
        'error',
        targetSid,
        `错误 · ${label}`,
        `会话 ${label}（${targetSid.slice(0, 8)}）发生模拟异常，用于验证错误通知样式。`,
      )
      return
    }
    if (kind === 'notification') {
      pushNotification(
        'message',
        targetSid,
        label,
        '这是一条测试消息通知，用于验证不同主题配色下的通知卡片样式与 15 秒自动关闭。',
      )
      return
    }
    const reqId = `test-approval-${Date.now()}`
    const mockApproval = {
      session_id: targetSid,
      request_id: reqId,
      tool_call_id: `call_test_${Date.now()}`,
      tool_name: 'run_command',
      title: 'echo "permission test"',
      args: {},
      options: [
        { optionId: 'allow', name: '允许（测试）', kind: 'allow_once' },
        { optionId: 'deny', name: '拒绝（测试）', kind: 'reject_once' },
      ],
      created_at: new Date().toISOString(),
    }
    pendingApprovals.value = [...pendingApprovals.value, mockApproval]
    const isVisible = targetSid === selectedSessionId.value || activeSplitIds.value.includes(targetSid)
    if (!isVisible) {
      pushNotification('approval', targetSid, `需要审批 · ${label}`, 'run_command: echo "permission test"')
    }
  }

  const qaUnreadBySession = ref<Record<string, boolean>>({})
  function clearQaUnread(sessionId: string) {
    if (!qaUnreadBySession.value[sessionId]) return
    const next = { ...qaUnreadBySession.value }
    delete next[sessionId]
    qaUnreadBySession.value = next
  }

  return {
    qaUnreadBySession,
    clearQaUnread,
    triggerLocalTest,
    wsConnected,
    wsReconnectExhausted,
    manualReconnectWs,
    serverUpdated,
    serviceState,
    isServiceDraining,
    agyVersion,
    usingSystemTTS,
    ttsStatus,
    ttsEnabled,
    pcTtsSwitch,
    pcTtsConnState,
    togglePcTts,
    voices,
    volume,
    setVolume,
    isPlaying,
    isPaused,
    isSynthesizing,
    togglePlayPause,
    stopPlayback,
    currentQuota,
    fallbackQuota,
    sessionQuotas,
    sessions,
    orderedSessions,
    selectedSessionId,
    selectedSession,
    splitSessionIds,
    activeSplitIds,
    setMaxExtraSplits,
    addToSplit,
    removeFromSplit,
    turnsBySession,
    hasMoreBySession,
    totalTurnsBySession,
    shellCardsBySession,
    swarmStatuses,
    pendingApprovals,
    restartingSessionIds,
    projects,
    settings,
    updateSettings,
    errorMessage,
    errors,
    unreadErrorCount,
    dismissErrorBanner,
    reportError,
    syncSnapshot,
    selectSession,
    loadTurns,
    loadOneMoreTurn,
    refreshProjects,
    refreshTTS,
    refreshQuota,
    refreshErrors,
    ackErrors,
    clearErrors,
    openSession,
    reconnectSession,
    sendPrompt,
    executeReadonlyShell,
    cancelSession,
    setSessionMode,
    setConfigOption,
    restartSession,
    stopSession,
    closeSession,
    deleteSession,
    patchSession,
    reorderSessions,
    undoingSessionId,
    isUndoing,
    isSessionUndoing,
    undoLastTurn,
    respondApproval,
    testApprovalSound: playApprovalChime,
    activeApproval,
    approvalOpenTrigger,
    approvalModalSuppressed,
    reopenApprovalModal,
    setModalInteracting,
    setApprovalModalOpen,
    setComposerInteracting,
    setComposerFocused,
    composerFocused,
    sendingMessage,
    stoppingSession,
    isSessionSending,
    isSessionStopping,
    loadingMoreTurns,
    notifications,
    dismissNotification,
    openNotification,
    progress,
    localAutoPlay,
    getSessionAutoPlay,
    toggleGlobalAutoPlay,
    playCursor,
    currentPlayingTurnId,
    currentPlayingBlockIndex,
    canPlayPrev,
    canPlayNext,
    playBlock,
    getBlocksForTurn,
    promoteSessionLocally,
    playPrev,
    playNext,
    playCustomSegments,
    playTurn,
    playSegments,
    currentSegmentIndex,
    currentPlayKey,
    autoplayBlocked,
    thinkingTranslations,
    translatingTurnIds,
    showToolDiffDetails,
    setShowToolDiffDetails,
    autoReloadOnServerUpdate,
    setAutoReloadOnServerUpdate,
    flushDraftsAndReload,
    translateThinking,
    errorLogs,
    quota,
    refreshingQuota,
    composerInteracting,
    latestArrivedTurn,
    tailServiceLogs,
    uploadAndSendImages,
    isSessionRestarting,
    turnsForSession,
    shellCardsForSession,
    toggleSessionAutoPlay,
    toggleSessionApprovalSound,
    toggleSessionPin,
    renameSession,
    pinToSplit,
    unpinFromSplit: removeFromSplit,
    clearError: dismissErrorBanner,
    refreshSessions: syncSnapshot,
    setSessionConfig: setConfigOption,
    sessionHasMore: hasMoreBySession,
    init,
  }
})
