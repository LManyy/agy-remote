// 轻量 PWA Service Worker：仅提供独立窗口安装支持，不缓存 /api 与 /ws 实时链路
self.addEventListener('install', event => {
  event.waitUntil(self.skipWaiting())
})

self.addEventListener('activate', event => {
  event.waitUntil(self.clients.claim())
})

self.addEventListener('fetch', () => {
  // 保持网络直连，避免干扰实时 API / WebSocket 与构建版本检测
})
