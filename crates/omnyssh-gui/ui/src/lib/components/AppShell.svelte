<script lang="ts">
  // The three fixed regions (tech-gui.md §2): sidebar (left), content (one thing),
  // status bar (full-width bottom). Content is passed in; the chrome is fixed. The
  // sidebar column width follows the collapse store; collapse is manual only — the
  // header button or ⌘B/Ctrl+B, never navigation.
  import type { Snippet } from 'svelte';
  import { onMount } from 'svelte';
  import Sidebar from './Sidebar.svelte';
  import StatusBar from './StatusBar.svelte';
  import CommandPalette from './CommandPalette.svelte';
  import SupportModal from './SupportModal.svelte';
  import AgentPanel from './AgentPanel.svelte';
  import KeySetupProgress from '$lib/screens/KeySetupProgress.svelte';
  import PassphrasePrompt from '$lib/screens/PassphrasePrompt.svelte';
  import PasswordPrompt from '$lib/screens/PasswordPrompt.svelte';
  import UpdateBanner from './UpdateBanner.svelte';
  import { support } from '$lib/stores/support';
  import { get } from 'svelte/store';
  import { sidebarCollapsed, isCollapseChord, isCloseTabChord, isStreamerChord, isAgentChord, agentOpen } from '$lib/stores/ui';
  import { agentWidth } from '$lib/stores/agentWidth';
  import { locale, t } from '$lib/i18n';
  import { sessions } from '$lib/stores/sessions';
  import { activeEntity } from '$lib/stores/activeEntity';
  import { palette } from '$lib/stores/palette';
  import { dialogs } from '$lib/stores/dialogs';
  import { closeSession } from '$lib/stores/navigation';
  import { isMac } from '$lib/platform';
  import { streamerMode } from '$lib/stores/streamer';
  import { lastError } from '$lib/stores/notifications';

  let { children }: { children: Snippet } = $props();

  // The assistant rail is bound to the active terminal tab, and only while its PTY
  // exists (`termId` is the backend public id the agent API takes).
  let activeTerminal = $derived(
    (() => {
      const active = $activeEntity;
      if (active.kind !== 'session') return null;
      const session = $sessions.find((s) => s.id === active.id && s.kind === 'terminal');
      return session && session.termId != null ? session : null;
    })()
  );
  let columns = $derived(
    [
      $sidebarCollapsed ? 'var(--rail-w)' : '15rem',
      'minmax(0,1fr)',
      $agentOpen && activeTerminal ? `${$agentWidth}px` : null
    ]
      .filter(Boolean)
      .join(' ')
  );

  // Dragging the divider between the terminal and the assistant rail.
  let resizing = $state(false);

  function startResize(e: PointerEvent): void {
    e.preventDefault();
    resizing = true;
  }

  function onPointerMove(e: PointerEvent): void {
    if (!resizing) return;
    // The rail's width is what is left of the window to the right of the pointer.
    agentWidth.set(window.innerWidth - e.clientX);
  }

  function endResize(): void {
    if (!resizing) return;
    resizing = false;
    agentWidth.persist();
  }

  onMount(() => {
    void agentWidth.hydrate();
    void locale.hydrate();
  });

  function onKeydown(e: KeyboardEvent): void {
    if (isCollapseChord(e)) {
      e.preventDefault();
      sidebarCollapsed.toggle();
    } else if (isMac && isCloseTabChord(e)) {
      // As the tab's own close button; never the window, which has ⌘⇧W.
      e.preventDefault();
      // The palette is not a dialog, but it covers the session all the same.
      if (get(palette).open) return;
      const active = get(activeEntity);
      if (get(dialogs).length === 0 && active.kind === 'session') closeSession(active.id);
    } else if (isStreamerChord(e)) {
      e.preventDefault();
      streamerMode.toggle();
    } else if (isAgentChord(e)) {
      e.preventDefault();
      if (!activeTerminal) {
        // Nothing to talk to yet: open a terminal first, then the panel.
        lastError.set(get(t)('agent.needTerminal'));
        return;
      }
      agentOpen.toggle();
    }
  }
</script>

<svelte:window
  onkeydown={onKeydown}
  onpointermove={onPointerMove}
  onpointerup={endResize}
/>

<div
  class="relative grid h-screen grid-rows-[1fr_auto] overflow-hidden bg-bg text-fg transition-[grid-template-columns] duration-200 ease-out"
  style="grid-template-columns: {columns};"
>
  <!-- Draggable strip under the macOS overlay traffic lights; zero-height elsewhere
       (--titlebar-h, app.css). Sits below the z-40/z-50 overlays so they stay usable. -->
  <div data-tauri-drag-region class="absolute inset-x-0 top-0 z-20 h-[var(--titlebar-h)]"></div>
  <Sidebar />
  <main class="relative col-start-2 row-start-1 min-h-0 overflow-hidden">
    {@render children()}
    {#if $agentOpen && activeTerminal}
      <!-- The divider: drag it to resize the assistant rail; the width persists. -->
      <div
        role="separator"
        aria-orientation="vertical"
        aria-label="Resize assistant panel"
        class="absolute top-0 right-0 z-10 h-full w-1.5 cursor-col-resize transition hover:bg-accent/30"
        onpointerdown={startResize}
      ></div>
    {/if}
  </main>
  {#if $agentOpen && activeTerminal}
    <AgentPanel sessionId={activeTerminal.termId!} hostName={activeTerminal.hostName} />
  {/if}
  <StatusBar />
  <CommandPalette />
  {#if $support}
    <SupportModal />
  {/if}
  <KeySetupProgress />
  <PassphrasePrompt />
  <PasswordPrompt />
  <UpdateBanner />
</div>
