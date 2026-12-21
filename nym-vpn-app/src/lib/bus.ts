import { listen } from '@tauri-apps/api/event';

// Thin wrapper over Tauri events that also works in browser mock mode,
// where events are delivered through an in-memory bus.

type Listener = (payload: unknown) => void;

const local = new Map<string, Set<Listener>>();
const unlisteners: Array<() => void> = [];

export function isMockMode(): boolean {
  return import.meta.env.MODE === 'dev-browser';
}

export function emitLocal(name: string, payload: unknown): void {
  const set = local.get(name);
  if (!set) return;
  for (const fn of set) fn(payload);
}

export async function onEvent<T>(
  name: string,
  cb: (payload: T) => void,
): Promise<() => void> {
  if (isMockMode()) {
    let set = local.get(name);
    if (!set) {
      set = new Set();
      local.set(name, set);
    }
    const fn: Listener = (p) => cb(p as T);
    set.add(fn);
    const off = () => set!.delete(fn);
    unlisteners.push(off);
    return off;
  }
  const off = await listen<T>(name, (e) => cb(e.payload));
  unlisteners.push(off);
  return off;
}

export async function disposeListeners(): Promise<void> {
  while (unlisteners.length) {
    const off = unlisteners.pop();
    try {
      off?.();
    } catch {
      // ignore
    }
  }
}
