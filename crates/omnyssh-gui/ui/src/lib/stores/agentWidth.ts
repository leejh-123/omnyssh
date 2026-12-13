import { get, writable } from 'svelte/store';

// The assistant rail's width. A UI preference like the sidebar's collapse: persisted
// canonically in tauri-plugin-store and mirrored to localStorage so the first paint
// already has the right width (and a plain browser / Playwright keeps it too).

/** Wide enough for a command plus a status, narrow enough to leave the terminal usable. */
export const AGENT_MIN_WIDTH = 320;
export const AGENT_MAX_WIDTH = 640;
export const AGENT_DEFAULT_WIDTH = 368;

/** Coerce any dragged/stored value into the allowed range. Pure, so it is tested. */
export function clampAgentWidth(value: unknown): number {
  const n = typeof value === 'number' ? value : Number(value);
  if (!Number.isFinite(n)) return AGENT_DEFAULT_WIDTH;
  return Math.min(AGENT_MAX_WIDTH, Math.max(AGENT_MIN_WIDTH, Math.round(n)));
}

const LOCAL_KEY = 'omnyssh-agent-width';
const STORE_FILE = 'settings.json';
const STORE_KEY = 'agentWidth';

function mirrored(): number {
  try {
    const raw = localStorage.getItem(LOCAL_KEY);
    return raw == null ? AGENT_DEFAULT_WIDTH : clampAgentWidth(raw);
  } catch {
    return AGENT_DEFAULT_WIDTH;
  }
}

function mirrorLocal(width: number): void {
  try {
    localStorage.setItem(LOCAL_KEY, String(width));
  } catch {
    // localStorage unavailable (hardened webview): the store copy is canonical.
  }
}

async function persistStore(width: number): Promise<void> {
  try {
    const { load } = await import('@tauri-apps/plugin-store');
    const store = await load(STORE_FILE);
    await store.set(STORE_KEY, width);
    await store.save();
  } catch {
    // Not under Tauri (tests, vite preview): the localStorage mirror suffices.
  }
}

function createAgentWidth() {
  const initial = mirrored();
  const { subscribe, set: setStore } = writable<number>(initial);
  let current = initial;
  let interacted = false;

  function apply(width: number, user: boolean): void {
    const value = clampAgentWidth(width);
    current = value;
    setStore(value);
    mirrorLocal(value);
    if (user) {
      interacted = true;
      void persistStore(value);
    }
  }

  return {
    subscribe,
    set: (width: number) => apply(width, true),
    /** Persist the final width of a drag (one write, not one per pointer move). */
    persist: () => apply(current, true),
    async hydrate(): Promise<void> {
      try {
        const { load } = await import('@tauri-apps/plugin-store');
        const store = await load(STORE_FILE);
        const saved = await store.get<number>(STORE_KEY);
        if (!interacted && typeof saved === 'number') apply(saved, false);
      } catch {
        // Store unreachable: keep the mirrored value.
      }
    }
  };
}

export const agentWidth = createAgentWidth();
