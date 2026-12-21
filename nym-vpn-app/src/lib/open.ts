import { isMockMode } from './bus';

/** Open a URL in the system browser. */
export async function openExternal(url: string): Promise<void> {
  if (!url) return;
  if (isMockMode()) {
    window.open(url, '_blank', 'noopener,noreferrer');
    return;
  }
  try {
    const { openUrl } = await import('@tauri-apps/plugin-opener');
    await openUrl(url);
  } catch {
    window.open(url, '_blank', 'noopener,noreferrer');
  }
}
