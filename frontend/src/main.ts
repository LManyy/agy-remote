import { createApp } from 'vue'
import { createPinia } from 'pinia'
import './style.css'
import { initTheme } from './theme'
import App from './App.vue'

initTheme()
const app = createApp(App)
app.use(createPinia())
app.mount('#app')

if (typeof window !== 'undefined' && window.isSecureContext && 'serviceWorker' in navigator) {
  window.addEventListener('load', () => {
    void navigator.serviceWorker.register('/sw.js').catch(() => {})
  })
}
