const DB_NAME = 'agy-remote-draft-images'
const STORE_NAME = 'images'
const DB_VERSION = 1

function openDb(): Promise<IDBDatabase | null> {
  if (typeof indexedDB === 'undefined') return Promise.resolve(null)
  return new Promise(resolve => {
    try {
      const req = indexedDB.open(DB_NAME, DB_VERSION)
      req.onupgradeneeded = () => {
        const db = req.result
        if (!db.objectStoreNames.contains(STORE_NAME)) {
          db.createObjectStore(STORE_NAME)
        }
      }
      req.onsuccess = () => resolve(req.result)
      req.onerror = () => resolve(null)
    } catch {
      resolve(null)
    }
  })
}

export async function loadDraftImages(sessionId: string): Promise<File[]> {
  if (!sessionId) return []
  const db = await openDb()
  if (!db) return []
  return new Promise(resolve => {
    try {
      const tx = db.transaction(STORE_NAME, 'readonly')
      const req = tx.objectStore(STORE_NAME).get(sessionId)
      req.onsuccess = () => {
        const items = req.result
        if (!Array.isArray(items)) {
          resolve([])
          return
        }
        const files: File[] = []
        for (const item of items) {
          if (item instanceof File) {
            files.push(item)
          } else if (item && item.blob instanceof Blob) {
            files.push(
              new File([item.blob], String(item.name || 'image.png'), {
                type: String(item.type || item.blob.type || 'image/png'),
                lastModified: Number(item.lastModified || Date.now()),
              }),
            )
          }
        }
        resolve(files)
      }
      req.onerror = () => resolve([])
    } catch {
      resolve([])
    }
  })
}

export async function saveDraftImages(sessionId: string, files: File[]): Promise<void> {
  if (!sessionId) return
  const db = await openDb()
  if (!db) return
  return new Promise(resolve => {
    try {
      const tx = db.transaction(STORE_NAME, 'readwrite')
      const store = tx.objectStore(STORE_NAME)
      if (!files.length) {
        store.delete(sessionId)
      } else {
        const records = files.map(f => ({
          name: f.name,
          type: f.type,
          lastModified: f.lastModified,
          blob: f,
        }))
        store.put(records, sessionId)
      }
      tx.oncomplete = () => resolve()
      tx.onerror = () => resolve()
    } catch {
      resolve()
    }
  })
}

export async function deleteDraftImages(sessionId: string): Promise<void> {
  if (!sessionId) return
  await saveDraftImages(sessionId, [])
}
