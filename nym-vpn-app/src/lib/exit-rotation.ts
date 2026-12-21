export const EXIT_REUSE_COOLDOWN_MS = 24 * 60 * 60 * 1000;
const HISTORY_KEY = 'nymlite.exit-history';

type History = Record<string, number>;

function normalizeCode(code: string): string {
  return code.trim().toLowerCase();
}

function loadHistory(now = Date.now()): History {
  try {
    const raw = localStorage.getItem(HISTORY_KEY);
    if (!raw) return {};
    const parsed: unknown = JSON.parse(raw);
    if (!parsed || typeof parsed !== 'object') return {};
    const out: History = {};
    for (const [key, value] of Object.entries(parsed as Record<string, unknown>)) {
      if (
        typeof value === 'number' &&
        Number.isFinite(value) &&
        value <= now + 60_000 &&
        now - value < EXIT_REUSE_COOLDOWN_MS
      ) {
        out[normalizeCode(key)] = value;
      }
    }
    return out;
  } catch {
    return {};
  }
}

function saveHistory(history: History): void {
  try {
    localStorage.setItem(HISTORY_KEY, JSON.stringify(history));
  } catch {
    // history is best-effort; ignore storage failures
  }
}

/** Record that an exit country was used at `now`. */
export function recordExitLocation(code: string, now = Date.now()): void {
  const key = normalizeCode(code);
  if (!key) return;
  const history = loadHistory(now);
  history[key] = now;
  saveHistory(history);
}

export type ExitCandidate = { code: string; name: string };

export type ExitPick =
  | { ok: true; candidate: ExitCandidate }
  | { ok: false; retryInMs: number | null };

/**
 * Pick a random candidate that is neither the current exit location nor one
 * used within the cooldown window. When every candidate is on cooldown, report
 * how long until the first one becomes eligible again.
 */
export function pickFreshExitLocation(
  candidates: ExitCandidate[],
  currentCode: string | null,
  now = Date.now(),
  random: () => number = Math.random,
): ExitPick {
  const history = loadHistory(now);
  const current = currentCode ? normalizeCode(currentCode) : null;

  const fresh = candidates.filter((c) => {
    const code = normalizeCode(c.code);
    return code !== current && !Object.prototype.hasOwnProperty.call(history, code);
  });

  if (fresh.length > 0) {
    const idx = Math.min(fresh.length - 1, Math.floor(random() * fresh.length));
    return { ok: true, candidate: fresh[idx] };
  }

  let earliest: number | null = null;
  for (const c of candidates) {
    const usedAt = history[normalizeCode(c.code)];
    if (typeof usedAt === 'number') {
      const readyAt = usedAt + EXIT_REUSE_COOLDOWN_MS;
      if (earliest === null || readyAt < earliest) earliest = readyAt;
    }
  }

  return {
    ok: false,
    retryInMs: earliest !== null ? Math.max(0, earliest - now) : null,
  };
}
