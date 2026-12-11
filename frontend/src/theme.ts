import { ref } from 'vue'

export type ThemeId =
  | 'monokai'
  | 'tokyo-night'
  | 'gruvbox-dark'
  | 'dracula'
  | 'solarized-light'
  | 'catppuccin-latte'

export interface ThemeOption {
  id: ThemeId
  name: string
  description: string
  isDark: boolean
  swatches: [string, string, string, string]
}

export const THEMES: ThemeOption[] = [
  {
    id: 'monokai',
    name: 'Monokai Pro',
    description: '经典黑棕 · 洋红荧光绿',
    isDark: true,
    swatches: ['#272822', '#f92672', '#a6e22e', '#66d9ef'],
  },
  {
    id: 'tokyo-night',
    name: 'Tokyo Night',
    description: '深海霓虹 · 蓝紫青柠',
    isDark: true,
    swatches: ['#1a1b26', '#7aa2f7', '#bb9af7', '#9ece6a'],
  },
  {
    id: 'gruvbox-dark',
    name: 'Gruvbox Dark',
    description: '复古暖棕 · 琥珀橄榄',
    isDark: true,
    swatches: ['#282828', '#fe8019', '#fabd2f', '#b8bb26'],
  },
  {
    id: 'dracula',
    name: 'Dracula',
    description: '暗夜紫黑 · 粉青霓虹',
    isDark: true,
    swatches: ['#282a36', '#bd93f9', '#ff79c6', '#50fa7b'],
  },
  {
    id: 'solarized-light',
    name: 'Solarized Light',
    description: '暖纸浅色 · 蓝青琥珀',
    isDark: false,
    swatches: ['#fdf6e3', '#268bd2', '#2aa198', '#b58900'],
  },
  {
    id: 'catppuccin-latte',
    name: 'Catppuccin Latte',
    description: '现代浅灰 · 薰衣草桃橙',
    isDark: false,
    swatches: ['#eff1f5', '#1e66f5', '#8839ef', '#fe640b'],
  },
]

const STORAGE_KEY = 'agy-remote-theme'
const VALID_IDS = new Set<string>(THEMES.map(t => t.id))
const LEGACY_MAP: Record<string, ThemeId> = {
  indigo: 'catppuccin-latte',
  emerald: 'catppuccin-latte',
  amber: 'solarized-light',
  rose: 'catppuccin-latte',
  'slate-dark': 'tokyo-night',
  'forest-dark': 'gruvbox-dark',
}

export const currentTheme = ref<ThemeId>('monokai')

function applyThemeToDom(id: ThemeId) {
  if (typeof document === 'undefined') return
  const meta = THEMES.find(t => t.id === id) ?? THEMES[0]
  document.documentElement.dataset.theme = meta.id
  document.documentElement.classList.toggle('theme-dark', meta.isDark)
  document.documentElement.style.colorScheme = meta.isDark ? 'dark' : 'light'
}

export function initTheme() {
  let saved: ThemeId = 'monokai'
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY) || ''
    if (VALID_IDS.has(raw)) {
      saved = raw as ThemeId
    } else if (raw && LEGACY_MAP[raw]) {
      saved = LEGACY_MAP[raw]
    }
  } catch {
    // ignore storage errors
  }
  currentTheme.value = saved
  applyThemeToDom(saved)
}

export function setTheme(id: ThemeId) {
  if (!VALID_IDS.has(id)) return
  currentTheme.value = id
  applyThemeToDom(id)
  try {
    window.localStorage.setItem(STORAGE_KEY, id)
  } catch {
    // ignore storage errors
  }
}
