export type ServiceState = 'starting' | 'running' | 'draining' | 'stopped'

export interface HealthResponse {
  ok: boolean
  service?: string
  service_state?: ServiceState
  build_id?: string
  active_sessions?: number
  agy_version?: string
  tts_enabled?: boolean
}

export interface PlanStepItem {
  title: string
  status: 'pending' | 'in_progress' | 'done' | 'skipped' | 'failed' | string
}

export interface ConfigOptionChoice {
  value: string
  name: string
  description?: string | null
}

export interface ConfigOption {
  id: string
  name: string
  currentValue?: string
  current_value?: string
  options: ConfigOptionChoice[]
}

export interface AvailableCommand {
  name: string
  description: string
}

export interface TurnUsage {
  inputTokens?: number
  outputTokens?: number
  cachedReadTokens?: number
  cachedWriteTokens?: number
  thoughtTokens?: number
  totalTokens?: number
}

export interface ToolCallUpdate {
  toolCallId?: string
  tool_call_id?: string
  name: string
  title?: string
  kind?: string
  status: 'in_progress' | 'pending' | 'completed' | 'failed' | string
  args?: Record<string, unknown>
  rawOutput?: unknown
  raw_output?: unknown
}

export interface StoredTurn {
  id: number
  session_id: string
  turn_index: number
  user_text: string
  user_images_json: string
  thinking_text: string
  response_text: string
  tool_calls: ToolCallUpdate[]
  plan_steps: PlanStepItem[]
  stop_reason?: string | null
  usage?: TurnUsage | null
  status: 'running' | 'done' | 'error' | 'cancelled' | string
  created_at: string
  updated_at: string
}

export interface TurnPageResult {
  turns: StoredTurn[]
  has_more: boolean
  total: number
}

export interface PermissionOption {
  optionId?: string
  option_id?: string
  name: string
  kind?: string
}

export interface PendingApprovalRecord {
  session_id: string
  request_id: string | number
  tool_call_id: string
  tool_name: string
  title: string
  args: Record<string, unknown>
  options: PermissionOption[]
  created_at: string
}

export interface ShellResult {
  command: string
  exit_code: number
  stdout: string
  stderr: string
  duration_ms: number
}

export interface ShellCardItem {
  id: string
  session_id: string
  command: string
  exit_code: number
  stdout: string
  stderr: string
  duration_ms: number
  created_at: string
}

export interface SessionRuntimeView {
  session_id: string
  cwd: string
  title: string
  custom_title?: boolean
  pinned?: boolean
  sort_order?: number
  auto_play?: boolean
  approval_sound?: boolean
  mode_id: string
  model_id: string
  config_options: ConfigOption[]
  available_commands: AvailableCommand[]
  usage_used: number
  usage_size: number
  sandbox: boolean
  skip_permissions: boolean
  process_pid?: number | null
  run_state: 'initializing' | 'idle' | 'running' | 'waiting_approval' | 'closing' | 'faulted' | string
  active_tasks?: number
  created_at?: string
  updated_at: string
}

export interface ProjectSessionRef {
  conversation_id: string
  title: string
  updated_at: string
}

export interface ProjectItem {
  id: string
  name: string
  cwd: string
  is_default?: boolean
  sessions: ProjectSessionRef[]
}

export interface ArtifactDoc {
  name: string
  path: string
  markdown: string
}

export interface ErrorLogItem {
  id: number
  level?: string
  source?: string
  target?: string
  session_id?: string | null
  message: string
  unread: boolean
  created_at: string
}

export interface RemoteSettings {
  skip_code_blocks: boolean
  skip_urls: boolean
  speak_link_text: boolean
  path_filename_only: boolean
  include_thinking: boolean
  translate_non_zh_summary: boolean
  prewarm_translate_on_send: boolean
  preempt_summary_by_content: boolean
  speed: number
  voice: string
  approval_sound_enabled: boolean
  auto_jump_new_message: boolean
  auto_switch_session: boolean
  auto_promote_new_message_tab: boolean
}

export interface PlayCursor {
  sessionId: string
  turnId: number
  blockIndex: number
}

export interface TranslateStatus {
  enabled: boolean
  online: boolean
  base_url: string
  error?: string
  state?: 'unloaded' | 'loading' | 'ready' | 'unknown' | string
  current_model?: string | null
  default_model?: string | null
  idle_timeout_seconds?: number | null
  unload_in_seconds?: number | null
}

export interface TTSStatus {
  enabled: boolean
  online: boolean
  base_url: string
  source_dir: string
  error: string
}

export interface TTSVoiceInfo {
  name: string
  locale: string
  locale_name: string
  installed: boolean
}

export interface QuotaGroupInfo {
  name: string
  five_hour_pct?: number | null
  weekly_pct?: number | null
  five_hour_reset?: string
  weekly_reset?: string
  five_hour_reset_at?: number | null
  weekly_reset_at?: number | null
}

export interface QuotaInfo {
  five_hour_pct?: number | null
  weekly_pct?: number | null
  five_hour_reset_at?: number | null
  weekly_reset_at?: number | null
  five_hour_reset?: string
  weekly_reset?: string
  updated_at?: number | null
  groups?: QuotaGroupInfo[]
}

export interface SwarmMemberStatus {
  name: string
  role?: string
  state: 'working' | 'waiting' | 'done' | 'killed' | string
  task?: string
  model?: string
  workspace_mode?: string
  conversation_id?: string
  last_post?: string
  last_post_time?: string
  last_seq?: number
}

export interface SwarmBoardPost {
  seq: number
  agent: string
  text: string
  time: string
  kind?: string
}

export interface SwarmThreadStatus {
  id: string
  title: string
  goal?: string
  tasks?: string[]
  done_count?: number
  working_count?: number
  total_count?: number
}

export interface SwarmStatus {
  conversation_id: string
  title: string
  created_at?: string
  goal?: { title: string; line: string }
  posts_count: number
  posts?: SwarmBoardPost[]
  active?: boolean
  completed?: boolean
  summary?: { working: number; waiting: number; done: number; killed: number; total: number }
  members: SwarmMemberStatus[]
  threads?: SwarmThreadStatus[]
}

export interface UploadedImageInfo {
  name: string
  path: string
  mime_type: string
  data: string
}

export interface SnapshotResponse {
  service_state?: ServiceState
  build_id?: string
  agy_version?: string
  sessions: Record<string, unknown>[]
  stored_sessions?: Record<string, unknown>[]
  session_id: string | null
  turns: StoredTurn[]
  has_more: boolean
  total: number
  approvals: PendingApprovalRecord[]
  settings: Partial<RemoteSettings>
  unread_error_count: number
  swarm_statuses?: Record<string, SwarmStatus>
}
