import { get, writable } from 'svelte/store';

// The assistant panel's conversation, one per terminal tab (tech-gui.md's GUI
// conventions: a store per domain, pure reducers, unit-testable). Backend events
// carry the *public* session id, which is the key here — not the frontend tab id.
//
// Items are exactly what the panel draws, in order: prose turns (user/assistant)
// and tool cards. Tool cards are updated in place by `toolCall`/`toolResult`, so a
// command's status moves awaiting → running → ok/failed without reordering.

export type ToolStatus = 'awaiting' | 'running' | 'ok' | 'failed' | 'denied' | 'blocked';

export interface AgentTextItem {
  kind: 'text';
  role: 'user' | 'assistant';
  text: string;
}

export interface AgentToolItem {
  kind: 'tool';
  callId: string;
  tool: string;
  command: string | null;
  status: ToolStatus;
  output: string;
  exitCode: number | null;
}

export type AgentItem = AgentTextItem | AgentToolItem;

export interface AgentPanelState {
  sessionId: number;
  /** The run in flight, or null when idle. */
  runId: number | null;
  busy: boolean;
  items: AgentItem[];
  /** A failure to show under the conversation (turn errors, not tool failures). */
  error: string | null;
}

export function blankPanel(sessionId: number): AgentPanelState {
  return { sessionId, runId: null, busy: false, items: [], error: null };
}

function createAgentPanels() {
  const { subscribe, update } = writable<Record<number, AgentPanelState>>({});

  const edit = (sessionId: number, fn: (panel: AgentPanelState) => AgentPanelState): void => {
    update((all) => ({ ...all, [sessionId]: fn(all[sessionId] ?? blankPanel(sessionId)) }));
  };

  return {
    subscribe,
    /** Make sure a tab has a panel object (idempotent). */
    ensure(sessionId: number): void {
      update((all) => (all[sessionId] ? all : { ...all, [sessionId]: blankPanel(sessionId) }));
    },
    /** Seed from `agent_history` after a reload; tool rows are not replayed. */
    load(
      sessionId: number,
      history: { role: string; content: string; toolName?: string | null }[]
    ): void {
      edit(sessionId, (p) => ({
        ...p,
        items: history
          .filter((m) => m.role === 'user' || m.role === 'assistant')
          .map<AgentTextItem>((m) => ({
            kind: 'text',
            role: m.role === 'user' ? 'user' : 'assistant',
            text: m.content
          }))
      }));
    },
    addUser(sessionId: number, text: string): void {
      edit(sessionId, (p) => ({
        ...p,
        items: [...p.items, { kind: 'text', role: 'user', text }]
      }));
    },
    /** Append model prose, growing the last assistant bubble when there is one. */
    delta(sessionId: number, text: string): void {
      edit(sessionId, (p) => {
        const items = [...p.items];
        const last = items[items.length - 1];
        if (last?.kind === 'text' && last.role === 'assistant') {
          items[items.length - 1] = { ...last, text: last.text + text };
        } else {
          items.push({ kind: 'text', role: 'assistant', text });
        }
        return { ...p, items };
      });
    },
    begin(sessionId: number, runId: number): void {
      edit(sessionId, (p) => ({ ...p, runId, busy: true, error: null }));
    },
    toolCall(
      sessionId: number,
      call: {
        callId: string;
        tool: string;
        command: string | null;
        needsApproval: boolean;
        blocked: string | null;
      }
    ): void {
      edit(sessionId, (p) => ({
        ...p,
        items: [
          ...p.items,
          {
            kind: 'tool',
            callId: call.callId,
            tool: call.tool,
            command: call.command,
            status: call.blocked ? 'blocked' : call.needsApproval ? 'awaiting' : 'running',
            output: '',
            exitCode: null
          }
        ]
      }));
    },
    toolResult(
      sessionId: number,
      result: { callId: string; ok: boolean; output: string; exitCode: number | null; denied: boolean }
    ): void {
      edit(sessionId, (p) => ({
        ...p,
        items: p.items.map((item) =>
          item.kind === 'tool' && item.callId === result.callId
            ? {
                ...item,
                status: result.denied ? 'denied' : result.ok ? 'ok' : 'failed',
                output: result.output,
                exitCode: result.exitCode
              }
            : item
        )
      }));
    },
    /** Optimistically mark a card as allowed while the answer travels back. */
    markRunning(sessionId: number, callId: string): void {
      edit(sessionId, (p) => ({
        ...p,
        items: p.items.map((item) =>
          item.kind === 'tool' && item.callId === callId ? { ...item, status: 'running' } : item
        )
      }));
    },
    done(sessionId: number): void {
      edit(sessionId, (p) => ({ ...p, busy: false, runId: null }));
    },
    fail(sessionId: number, message: string): void {
      edit(sessionId, (p) => ({ ...p, busy: false, runId: null, error: message }));
    },
    reset(sessionId: number): void {
      edit(sessionId, () => blankPanel(sessionId));
    },
    get(sessionId: number): AgentPanelState {
      return get({ subscribe })[sessionId] ?? blankPanel(sessionId);
    }
  };
}

export const agentPanels = createAgentPanels();
