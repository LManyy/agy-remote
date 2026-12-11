interface AndroidTtsBridgeApi {
  isReady?: () => boolean
  isForeground?: () => boolean
  isScreenUnlocked?: () => boolean
  isBackgroundTtsEnabled?: () => boolean
  vibrate?: (durationMs: number) => void
  listVoices?: () => string
  speak?: (utteranceId: string, text: string, rate: number, volume: number, voiceName: string) => boolean
  stop?: () => void
}

interface AndroidUiBridgeApi {
  getExitMode?: () => string
  exitMode?: () => void
}

declare global {
  interface Window {
    AgyAndroidTTS?: AndroidTtsBridgeApi
    AgyAndroidUI?: AndroidUiBridgeApi
    __agyAndroidTTSEvent?: (utteranceId: string, eventType: string, message?: string) => void
  }
}

export function hasAndroidTtsBridge(): boolean {
  return typeof window !== 'undefined' && Boolean(window.AgyAndroidTTS && typeof window.AgyAndroidTTS.speak === 'function')
}

export function triggerDeviceVibrate(durationMs = 45): void {
  if (typeof window === 'undefined') return
  if (typeof window.AgyAndroidTTS?.vibrate === 'function') {
    try {
      window.AgyAndroidTTS.vibrate(durationMs)
      return
    } catch {
      // ignore
    }
  }
  if (isMobileDevice() && typeof navigator !== 'undefined' && typeof navigator.vibrate === 'function') {
    try {
      navigator.vibrate(durationMs)
    } catch {
      // ignore
    }
  }
}

export function isSystemTTSSupported(): boolean {
  if (typeof window === 'undefined') return false
  return hasAndroidTtsBridge() || 'speechSynthesis' in window
}

export function isMobileDevice(): boolean {
  if (typeof window === 'undefined' || typeof navigator === 'undefined') return false
  if (hasAndroidTtsBridge()) return true
  const ua = navigator.userAgent || ''
  const mobileUa = /Android|webOS|iPhone|iPad|iPod|BlackBerry|IEMobile|Opera Mini|Mobile/i.test(ua)
  const coarseTouch =
    typeof window.matchMedia === 'function' &&
    window.matchMedia('(pointer: coarse)').matches &&
    navigator.maxTouchPoints > 0
  return mobileUa || coarseTouch
}

export function listSystemTTSVoices(): { name: string; locale: string; locale_name: string; installed: boolean }[] {
  if (typeof window === 'undefined') return []
  if (hasAndroidTtsBridge() && typeof window.AgyAndroidTTS?.listVoices === 'function') {
    try {
      const parsed = JSON.parse(window.AgyAndroidTTS.listVoices() || '[]')
      if (Array.isArray(parsed)) {
        return parsed
          .filter((item): item is { name: string; locale?: string; locale_name?: string } => Boolean(item && typeof item.name === 'string'))
          .map(item => ({
            name: item.name,
            locale: item.locale || 'zh-CN',
            locale_name: item.locale_name || item.locale || 'Android 系统语音',
            installed: true,
          }))
      }
    } catch {
      // 忽略解析异常并回退空列表
    }
    return []
  }
  if (!('speechSynthesis' in window)) return []
  const raw = window.speechSynthesis.getVoices() || []
  const zhVoices = raw.filter(v => /^zh/i.test(v.lang))
  const chosen = zhVoices.length > 0 ? zhVoices : raw
  const seen = new Set<string>()
  const result: { name: string; locale: string; locale_name: string; installed: boolean }[] = []
  for (const v of chosen) {
    if (!v.name || seen.has(v.name)) continue
    seen.add(v.name)
    result.push({
      name: v.name,
      locale: v.lang || 'zh-CN',
      locale_name: v.lang || '系统语音',
      installed: true,
    })
  }
  return result
}

const TTS_NON_DECIMAL_DOT_RE = /(?<!\d)\.|\.(?!\d)/g
const TTS_NON_NUM_PERCENT_RE = /(?<!\d)%/g
const TTS_SYMBOL_TO_SPACE_RE = /[-~$_:/\\|=+*#@^&<>\[\]{}()'"`—–…·•【】「」『』（）《》“”‘’〔〕〖〗〘〙〚〛〝〞〟‟‹›«»〈〉｛｝［］±×÷≠≈≤≥∞√∑∫§¶†‡°℃℉№™®©▸▹❯›\u2190-\u21FF\u2500-\u27BF\u{1F300}-\u{1FAFF}]+/gu
const TTS_ZH_PUNCT_SPACE_RE = /\s*([，。！？；、])\s*/g
const TTS_CJK_INNER_SPACE_RE = /(?<=[\u4e00-\u9fff])\s+(?=[\u4e00-\u9fff])/g

/**
 * 与后端 normalize_for_tts 保持一致：过滤下划线、括号、箭头、框线、Emoji 并压缩中文间多余空格，避免手机系统 TTS 断句中断。
 */
export function normalizeForTTS(text: string): string {
  if (!text || !text.trim()) return ''
  return text
    .replace(TTS_NON_DECIMAL_DOT_RE, ' ')
    .replace(TTS_NON_NUM_PERCENT_RE, ' ')
    .replace(TTS_SYMBOL_TO_SPACE_RE, ' ')
    .replace(/\s+/g, ' ')
    .trim()
    .replace(TTS_ZH_PUNCT_SPACE_RE, '$1')
    .replace(TTS_CJK_INNER_SPACE_RE, '')
}

export class SystemSpeechPlayer {
  private currentUtterance: SpeechSynthesisUtterance | null = null
  private currentNativeId: string | null = null
  private nativeSeq = 0
  private lastText = ''
  private lastOptions: { rate: number; volume: number; voiceName?: string } = { rate: 1.2, volume: 1 }
  onEnded?: () => void
  onError?: (error: Error) => void
  onAutoplayBlocked?: () => void

  playText(text: string, options: { rate: number; volume: number; voiceName?: string }): void {
    const speakText = normalizeForTTS(text)
    if (!speakText) {
      this.onEnded?.()
      return
    }
    this.stop()
    this.lastText = text
    this.lastOptions = { ...options }

    const rate = Math.min(2, Math.max(0.5, Number.isFinite(options.rate) ? options.rate : 1.2))
    const volume = Math.min(1, Math.max(0, Number.isFinite(options.volume) ? options.volume : 1))

    // 优先使用自研 Android WebView 注入的原生 TextToSpeech 桥接
    if (hasAndroidTtsBridge() && window.AgyAndroidTTS?.speak) {
      const uid = `agy-tts-${++this.nativeSeq}-${Date.now()}`
      this.currentNativeId = uid
      window.__agyAndroidTTSEvent = (utteranceId: string, eventType: string, message?: string) => {
        if (this.currentNativeId !== utteranceId) return
        if (eventType === 'done') {
          this.currentNativeId = null
          this.onEnded?.()
        } else if (eventType === 'stopped') {
          this.currentNativeId = null
          this.onAutoplayBlocked?.()
        } else if (eventType === 'error') {
          this.currentNativeId = null
          this.onError?.(new Error(message || 'Android 原生 TTS 播报失败'))
        }
      }
      try {
        const started = window.AgyAndroidTTS.speak(uid, speakText, rate, volume, options.voiceName?.trim() || '')
        if (!started) {
          this.currentNativeId = null
          this.onError?.(new Error('Android 原生 TTS 尚未就绪，请稍后重试'))
        }
      } catch (error) {
        this.currentNativeId = null
        this.onError?.(error instanceof Error ? error : new Error(String(error)))
      }
      return
    }

    if (typeof window === 'undefined' || !('speechSynthesis' in window)) {
      this.onError?.(new Error('当前浏览器不支持系统 TTS'))
      return
    }

    const synth = window.speechSynthesis
    const utterance = new SpeechSynthesisUtterance(speakText)
    utterance.lang = 'zh-CN'
    utterance.rate = rate
    utterance.volume = volume

    const voices = synth.getVoices() || []
    const matched = options.voiceName?.trim()
      ? voices.find(v => v.name === options.voiceName?.trim())
      : voices.find(v => /^zh[-_]CN/i.test(v.lang) && v.default) ?? voices.find(v => /^zh/i.test(v.lang))
    if (matched) {
      utterance.voice = matched
      if (matched.lang) utterance.lang = matched.lang
    }

    this.currentUtterance = utterance
    utterance.onend = () => {
      if (this.currentUtterance !== utterance) return
      this.currentUtterance = null
      this.onEnded?.()
    }
    utterance.onerror = event => {
      if (this.currentUtterance !== utterance) return
      this.currentUtterance = null
      const code = event.error || ''
      if (code === 'canceled' || code === 'interrupted' || code === 'not-allowed') {
        // 非主动 cancel 的外部中断（来电/切后台/音频焦点被抢占）触发暂停回调，防止播放状态机永久阻塞
        this.onAutoplayBlocked?.()
        return
      }
      this.onError?.(new Error(code ? `系统 TTS 播报失败: ${code}` : '系统 TTS 播报失败'))
    }

    try {
      synth.speak(utterance)
    } catch (error) {
      this.currentUtterance = null
      this.onError?.(error instanceof Error ? error : new Error(String(error)))
    }
  }

  pause(): void {
    // Android Chrome 上 speechSynthesis.pause/resume 易阻塞，统一 cancel 并在恢复时重播当前段
    this.cancelOnly()
  }

  resume(volume?: number): void {
    if (!this.lastText) return
    this.playText(this.lastText, {
      ...this.lastOptions,
      volume: volume !== undefined ? volume : this.lastOptions.volume,
    })
  }

  setVolume(v: number): void {
    if (Number.isFinite(v)) {
      this.lastOptions.volume = Math.min(1, Math.max(0, v))
    }
  }

  private cancelOnly(): void {
    this.currentUtterance = null
    this.currentNativeId = null
    if (hasAndroidTtsBridge()) {
      try {
        window.AgyAndroidTTS?.stop?.()
      } catch {
        // ignore
      }
    }
    if (typeof window !== 'undefined' && 'speechSynthesis' in window) {
      try {
        window.speechSynthesis.cancel()
      } catch {
        // ignore
      }
    }
  }

  stop(): void {
    this.cancelOnly()
    this.lastText = ''
  }
}

let sharedChimeContext: AudioContext | null = null

export async function playApprovalChime(): Promise<void> {
  try {
    if (!sharedChimeContext || sharedChimeContext.state === 'closed') {
      sharedChimeContext = new AudioContext()
    }
    const context = sharedChimeContext
    if (context.state === 'suspended') await context.resume()
    const start = context.currentTime
    const roots = [440, 493.88, 554.37]
    const intervals = [1, 1.25, 1.5]
    for (const [round, root] of roots.entries()) {
      for (const [note, ratio] of intervals.entries()) {
        const at = start + round * 0.92 + note * 0.22
        const end = at + (note === 2 ? 0.32 : 0.20)
        const oscillator = context.createOscillator()
        const gain = context.createGain()
        oscillator.type = 'sine'
        oscillator.frequency.value = root * ratio
        gain.gain.setValueAtTime(0, at)
        gain.gain.linearRampToValueAtTime(0.10 + round * 0.015, at + 0.025)
        gain.gain.exponentialRampToValueAtTime(0.0001, end)
        oscillator.connect(gain).connect(context.destination)
        oscillator.start(at)
        oscillator.stop(end)
      }
    }
  } catch {
    // 忽略浏览器音频上下文策略限制
  }
}

export class SegmentAudioPlayer {
  private audio: HTMLAudioElement | null = null
  private url: string | null = null
  onEnded?: () => void
  onTimeUpdate?: (progress: { currentTime: number; duration: number }) => void
  onError?: (error: Error) => void
  onAutoplayBlocked?: () => void

  async playBlob(blob: Blob, volume: number): Promise<void> {
    this.stop()
    try {
      const audio = new Audio()
      this.audio = audio
      this.url = URL.createObjectURL(blob)
      audio.onended = () => {
        if (this.audio !== audio) return
        this.stop()
        this.onEnded?.()
      }
      audio.onerror = () => this.fail(audio, new Error(audio.error?.message || '音频播放失败'))
      audio.ontimeupdate = audio.ondurationchange = () => {
        if (this.audio === audio) this.onTimeUpdate?.(this.getProgress())
      }
      audio.src = this.url
      this.setVolume(volume)
    } catch (error) {
      this.stop()
      this.onError?.(error instanceof Error ? error : new Error(String(error)))
      return
    }
    await this.resume()
  }

  private fail(audio: HTMLAudioElement, error: unknown) {
    if (this.audio !== audio) return
    this.stop()
    this.onError?.(error instanceof Error ? error : new Error(String(error)))
  }

  pause() { this.audio?.pause() }

  async resume(): Promise<void> {
    const audio = this.audio
    if (!audio) return
    try {
      await audio.play()
    } catch (error) {
      if (audio.paused && error instanceof DOMException && error.name === 'AbortError') return
      if (error instanceof DOMException && error.name === 'NotAllowedError') {
        this.onAutoplayBlocked?.()
        return
      }
      this.fail(audio, error)
    }
  }

  stop() {
    const audio = this.audio
    this.audio = null
    if (audio) {
      audio.onended = audio.onerror = audio.ontimeupdate = audio.ondurationchange = null
      audio.pause()
      audio.removeAttribute('src')
      audio.load()
    }
    if (this.url !== null) URL.revokeObjectURL(this.url)
    this.url = null
  }

  setVolume(v: number) {
    if (this.audio && Number.isFinite(v)) this.audio.volume = Math.min(1, Math.max(0, v))
  }

  getProgress() {
    const duration = this.audio?.duration
    return {
      currentTime: this.audio?.currentTime || 0,
      duration: duration && Number.isFinite(duration) ? duration : 0,
    }
  }
}
