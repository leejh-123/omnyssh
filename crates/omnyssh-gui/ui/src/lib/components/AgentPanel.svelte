<script lang="ts">
  // The assistant rail (plan A): it talks to the model and, through the backend,
  // types commands into *this tab's* shell — so every command shows up in the
  // terminal on the left. The panel itself never touches SSH: it sends a prompt,
  // streams events back, and answers confirmation cards.
  import { onMount } from 'svelte';
  import { agentPanels, blankPanel } from '$lib/stores/agent';
  import {
    agentApprove,
    agentCancel,
    agentConfigGet,
    agentHistory,
    agentReset,
    agentSend
  } from '$lib/ipc/commands';
  import { lastError } from '$lib/stores/notifications';
  import type { AiConfigDto } from '$lib/bindings';
  import { t, type TKey } from '$lib/i18n';
  import Markdown from './Markdown.svelte';

  let { sessionId, hostName }: { sessionId: number; hostName: string } = $props();

  let panel = $derived($agentPanels[sessionId] ?? blankPanel(sessionId));
  let config = $state<AiConfigDto | null>(null);
  let input = $state('');
  let body: HTMLDivElement | undefined = $state();

  const modeKey: Record<string, TKey> = {
    readOnly: 'agent.mode.readOnly',
    ask: 'agent.mode.ask',
    auto: 'agent.mode.auto'
  };

  const statusKey: Record<string, TKey> = {
    awaiting: 'agent.status.awaiting',
    running: 'agent.status.running',
    ok: 'agent.status.ok',
    failed: 'agent.status.failed',
    denied: 'agent.status.denied',
    blocked: 'agent.status.blocked'
  };
  const statusTone: Record<string, string> = {
    awaiting: 'text-status-warn',
    running: 'text-muted',
    ok: 'text-status-ok',
    failed: 'text-status-crit',
    denied: 'text-status-crit',
    blocked: 'text-status-crit'
  };

  onMount(() => {
    void (async () => {
      try {
        config = await agentConfigGet();
      } catch {
        // Settings unreadable: the send path reports it if it matters.
      }
    })();
  });

  // One conversation per terminal tab: the assistant types into *this* shell, so its
  // history must travel with the tab (cwd, env, sudo state are per tab). Switching
  // tabs swaps the thread; the backend already keys history by session id.
  $effect(() => {
    const id = sessionId;
    agentPanels.ensure(id);
    void (async () => {
      try {
        agentPanels.load(id, await agentHistory(id));
      } catch {
        // A first run has no history; nothing to restore.
      }
    })();
  });

  // Keep the newest turn in view.
  $effect(() => {
    void panel.items.length;
    if (body) body.scrollTop = body.scrollHeight;
  });

  async function send(): Promise<void> {
    const text = input.trim();
    if (!text || panel.busy) return;
    input = '';
    agentPanels.addUser(sessionId, text);
    agentPanels.begin(sessionId, 0);
    try {
      const run = await agentSend(sessionId, text);
      agentPanels.begin(sessionId, run);
    } catch (e) {
      const message = e instanceof Error ? e.message : String(e);
      agentPanels.fail(sessionId, message);
      lastError.set(message);
    }
  }

  function onKeydown(e: KeyboardEvent): void {
    if (e.key === 'Enter' && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      void send();
    }
  }

  async function decide(
    callId: string,
    decision: 'allow_once' | 'allow_host' | 'deny'
  ): Promise<void> {
    if (decision !== 'deny') agentPanels.markRunning(sessionId, callId);
    try {
      await agentApprove(callId, decision);
    } catch (e) {
      lastError.set(e instanceof Error ? e.message : String(e));
    }
  }

  async function cancel(): Promise<void> {
    if (!panel.runId) return;
    try {
      await agentCancel(panel.runId);
    } catch (e) {
      lastError.set(e instanceof Error ? e.message : String(e));
    }
  }

  async function reset(): Promise<void> {
    try {
      await agentReset(sessionId);
    } catch {
      // Clearing locally is still useful if the backend refused.
    }
    agentPanels.reset(sessionId);
  }
</script>

<aside
  class="col-start-3 row-start-1 flex h-full min-h-0 flex-col overflow-hidden border-l border-default bg-surface"
  aria-label={$t('settings.assistant')}
>
  <header class="flex items-center gap-2 border-b border-default px-3 py-3">
    <span class="min-w-0 flex-1 truncate text-sm font-semibold" title={hostName}>{hostName}</span>
    {#if panel.busy}
      <span class="shrink-0 text-[11px] text-muted" aria-live="polite">{$t('agent.answering')}</span>
    {/if}
    {#if panel.busy}
      <button
        type="button"
        class="rounded-full border border-strong px-2.5 py-1 text-xs text-muted transition hover:bg-surface-inset hover:text-fg"
        onclick={cancel}>{$t('agent.stop')}</button
      >
    {/if}
    <button
      type="button"
      class="rounded-full border border-strong px-2.5 py-1 text-xs text-muted transition hover:bg-surface-inset hover:text-fg"
      onclick={reset}>{$t('agent.new')}</button
    >
  </header>

  <div bind:this={body} class="min-h-0 flex-1 select-text space-y-3 overflow-y-auto px-3 py-3 text-sm">
    {#if panel.items.length === 0}
      <p class="text-xs leading-relaxed text-muted">
        {$t('agent.empty')}
        {config ? $t(modeKey[config.approval]) : ''}
      </p>
    {/if}

    {#each panel.items as item, index (item.kind === 'tool' ? item.callId : `t${index}`)}
      {#if item.kind === 'text'}
        {#if item.role === 'user'}
          <div class="ml-6 rounded-xl bg-surface-inset px-3 py-2 whitespace-pre-wrap break-words">
            {item.text}
          </div>
        {:else}
          <!-- The model writes Markdown (tables, code, bold); render it rather than
               dumping the raw source. User turns above stay verbatim. -->
          <Markdown source={item.text} />
        {/if}
      {:else}
        <div class="rounded-xl border border-default bg-surface-raised px-3 py-2">
          <div class="flex items-center gap-2">
            <code class="min-w-0 flex-1 truncate text-xs text-fg" title={item.command ?? item.tool}>
              {item.command ?? item.tool}
            </code>
            <span class="shrink-0 text-[11px] {statusTone[item.status]}">
              {$t(statusKey[item.status])}
            </span>
          </div>

          {#if item.status === 'awaiting'}
            <div class="mt-2 flex flex-wrap gap-1.5">
              <button
                type="button"
                class="rounded-full bg-accent px-3 py-1 text-xs text-accent-fg"
                onclick={() => decide(item.callId, 'allow_once')}>{$t('agent.allowOnce')}</button
              >
              <button
                type="button"
                class="rounded-full border border-strong px-3 py-1 text-xs text-fg hover:bg-surface-inset"
                onclick={() => decide(item.callId, 'allow_host')}>{$t('agent.allowHost')}</button
              >
              <button
                type="button"
                class="rounded-full border border-strong px-3 py-1 text-xs text-muted hover:bg-surface-inset hover:text-fg"
                onclick={() => decide(item.callId, 'deny')}>{$t('agent.deny')}</button
              >
            </div>
          {/if}

          {#if item.output}
            <details class="mt-2">
              <summary class="cursor-pointer text-[11px] text-muted">{$t('agent.output')}</summary>
              <pre class="mt-1 max-h-56 overflow-auto whitespace-pre-wrap break-words text-[11px] leading-relaxed text-muted">{item.output}</pre>
            </details>
          {/if}
        </div>
      {/if}
    {/each}

    {#if panel.error}
      <p class="rounded-lg border border-default px-3 py-2 text-xs text-status-crit">{panel.error}</p>
    {/if}
  </div>

  <div class="border-t border-default p-3">
    <textarea
      bind:value={input}
      onkeydown={onKeydown}
      rows="3"
      placeholder={$t('agent.placeholder')}
      class="w-full resize-none rounded-xl bg-surface-inset px-3 py-2 text-sm text-fg outline-none placeholder:text-muted focus-visible:ring-2 focus-visible:ring-focus"
      disabled={false}
    ></textarea>
    <div class="mt-2 flex items-center gap-2">
      <span class="flex-1 truncate text-[11px] text-muted">
        {config ? `${config.model} · ${$t(modeKey[config.approval])}` : $t('agent.configHint')}
      </span>
      <button
        type="button"
        class="rounded-full bg-accent px-4 py-1.5 text-xs text-accent-fg disabled:opacity-50"
        disabled={panel.busy || input.trim().length === 0}
        onclick={send}>{$t('agent.send')}</button
      >
    </div>
  </div>
</aside>
