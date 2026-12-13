<script lang="ts">
  // Minimal settings (tech-gui.md §4.3): the light/dark theme mirrored from the sidebar
  // (§5.1), the metric auto-refresh interval and the tray (tauri-plugin-store UI prefs),
  // and the update preferences (`check_on_startup`) + a manual update check. Update prefs
  // persist to the shared config via `save_update_config`; the rest are frontend prefs.
  import { onMount } from 'svelte';
  import type { AiConfigDto, AiConfigInputDto, UpdateConfigDto } from '$lib/bindings';
  import { Surface, Icon } from '$lib/theme';
  import { theme } from '$lib/stores/theme';
  import { streamerMode } from '$lib/stores/streamer';
  import { refreshInterval, REFRESH_OPTIONS } from '$lib/stores/settings';
  import { traySupport, trayBehavior } from '$lib/stores/tray';
  import { confirmQuit } from '$lib/stores/quit';
  import { isMac } from '$lib/platform';
  import { offerUpdate } from '$lib/stores/update';
  import { lastError } from '$lib/stores/notifications';
  import {
    agentConfigGet,
    agentConfigSave,
    agentTestConnection,
    checkUpdate,
    loadUpdateConfig,
    saveUpdateConfig
  } from '$lib/ipc/commands';
  import { installedVersion } from '$lib/ipc/appInfo';
  import { locale, LOCALE_NAMES, t, type Locale, type TKey } from '$lib/i18n';

  const message = (e: unknown): string => (e instanceof Error ? e.message : String(e));
  const formatInterval = (secs: number): string => (secs < 60 ? `${secs}s` : `${secs / 60}m`);

  let updateConfig = $state<UpdateConfigDto | null>(null);
  let version = $state<string | null>(null);
  type CheckState =
    | { kind: 'idle' }
    | { kind: 'checking' }
    | { kind: 'upToDate' }
    | { kind: 'available'; version: string }
    | { kind: 'error'; message: string };
  let check = $state<CheckState>({ kind: 'idle' });

  // Assistant settings. `aiKey` holds a newly typed key only; an empty field means
  // "keep the stored one", which is why the stored key is shown masked and never
  // round-trips. Every save is a full replace except the key.
  let ai = $state<AiConfigDto | null>(null);
  let aiKey = $state('');
  let aiBusy = $state(false);
  let aiStatus = $state<string | null>(null);
  let aiError = $state<string | null>(null);

  const localeOptions = (Object.keys(LOCALE_NAMES) as Locale[]).map((value) => ({ value, label: LOCALE_NAMES[value] }));

  const approvalOptions: { value: AiConfigDto['approval']; labelKey: TKey }[] = [
    { value: 'readOnly', labelKey: 'agent.mode.readOnly' },
    { value: 'ask', labelKey: 'agent.mode.ask' },
    { value: 'auto', labelKey: 'agent.mode.auto' }
  ];

  const reasoningOptions: { value: AiConfigDto['reasoningEffort']; labelKey: TKey }[] = [
    { value: 'off', labelKey: 'settings.reasoning.off' },
    { value: 'low', labelKey: 'settings.reasoning.low' },
    { value: 'medium', labelKey: 'settings.reasoning.medium' },
    { value: 'high', labelKey: 'settings.reasoning.high' }
  ];

  function aiInput(patch: Partial<AiConfigInputDto> = {}): AiConfigInputDto | null {
    if (!ai) return null;
    return {
      enabled: ai.enabled,
      baseUrl: ai.baseUrl,
      model: ai.model,
      apiKey: aiKey.trim() ? aiKey.trim() : null,
      temperature: ai.temperature,
      maxTokens: ai.maxTokens,
      contextLimit: ai.contextLimit,
      reasoningEffort: ai.reasoningEffort,
      maxToolRounds: ai.maxToolRounds,
      commandTimeoutSecs: ai.commandTimeoutSecs,
      approval: ai.approval,
      systemExtra: ai.systemExtra,
      ...patch
    };
  }

  async function saveAi(patch: Partial<AiConfigInputDto> = {}): Promise<void> {
    const input = aiInput(patch);
    if (!input) return;
    aiBusy = true;
    aiError = null;
    aiStatus = null;
    try {
      ai = await agentConfigSave(input);
      aiKey = '';
      aiStatus = 'Saved.';
    } catch (e) {
      aiError = message(e);
    } finally {
      aiBusy = false;
    }
  }

  async function testAi(): Promise<void> {
    aiBusy = true;
    aiError = null;
    aiStatus = null;
    try {
      const reply = await agentTestConnection();
      aiStatus = reply ? `Model replied: ${reply}` : 'Connected.';
    } catch (e) {
      aiError = message(e);
    } finally {
      aiBusy = false;
    }
  }

  onMount(async () => {
    // Not awaited, so the update prefs never wait on it; a failed read leaves the row out.
    installedVersion().then((v) => (version = v), () => {});
    try {
      updateConfig = await loadUpdateConfig();
    } catch (e) {
      lastError.set(message(e));
    }
    try {
      ai = await agentConfigGet();
    } catch (e) {
      lastError.set(message(e));
    }
  });

  // Persist immediately; revert the optimistic flip if the write fails. Read-modify-write
  // fresh rather than from the mount-time cache: the update banner may have written a
  // `skipVersion` out-of-band, and `save_update_config` replaces the whole [update]
  // section — writing a stale copy would clobber that skip.
  async function toggleCheckOnStartup(): Promise<void> {
    if (!updateConfig) return;
    const previous = updateConfig;
    const desired = !previous.checkOnStartup;
    updateConfig = { ...previous, checkOnStartup: desired };
    try {
      const current = await loadUpdateConfig();
      const next = { ...current, checkOnStartup: desired };
      await saveUpdateConfig(next);
      updateConfig = next;
    } catch (e) {
      updateConfig = previous;
      lastError.set(message(e));
    }
  }

  async function checkNow(): Promise<void> {
    check = { kind: 'checking' };
    try {
      const info = await checkUpdate();
      if (info) {
        offerUpdate(info); // raise the banner too
        check = { kind: 'available', version: info.version };
      } else {
        check = { kind: 'upToDate' };
      }
    } catch (e) {
      check = { kind: 'error', message: message(e) };
    }
  }

  const seg =
    'rounded-lg px-3 py-1.5 text-sm transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus';
  const segState = (active: boolean): string =>
    active ? 'bg-accent text-accent-fg' : 'text-muted hover:bg-surface-inset hover:text-fg';
</script>

<section class="mx-auto min-h-full max-w-2xl p-6">
  <h1 class="mb-5 text-lg font-semibold tracking-tight">{$t('settings.title')}</h1>

  <div class="space-y-4">
    <!-- Appearance -->
    <Surface class="p-5">
      <h2 class="mb-3 text-sm font-semibold">{$t('settings.appearance')}</h2>
      <div class="flex items-center justify-between gap-4">
        <div>
          <p class="text-sm">{$t('settings.theme')}</p>
          <p class="text-xs text-muted">{$t('settings.themeDesc')}</p>
        </div>
        <div class="flex gap-1 rounded-xl bg-surface-inset p-1">
          <button
            type="button"
            class="{seg} {segState($theme === 'light')}"
            aria-pressed={$theme === 'light'}
            onclick={() => theme.set('light')}
          >
            <span class="flex items-center gap-1.5"><Icon name="sun" size={14} /> {$t('theme.light')}</span>
          </button>
          <button
            type="button"
            class="{seg} {segState($theme === 'dark')}"
            aria-pressed={$theme === 'dark'}
            onclick={() => theme.set('dark')}
          >
            <span class="flex items-center gap-1.5"><Icon name="moon" size={14} /> {$t('theme.dark')}</span>
          </button>
        </div>
      </div>
      <div class="mt-4 flex items-center justify-between gap-4 border-t border-default pt-4">
        <div>
          <p class="text-sm">{$t('settings.language')}</p>
          <p class="text-xs text-muted">{$t('settings.languageDesc')}</p>
        </div>
        <div class="flex gap-1 rounded-xl bg-surface-inset p-1">
          {#each localeOptions as option (option.value)}
            <button
              type="button"
              class="{seg} {segState($locale === option.value)}"
              aria-pressed={$locale === option.value}
              onclick={() => locale.set(option.value)}
            >
              {option.label}
            </button>
          {/each}
        </div>
      </div>
    </Surface>

    <!-- Privacy -->
    <Surface class="p-5">
      <h2 class="mb-3 text-sm font-semibold">{$t('settings.privacy')}</h2>
      <div class="flex items-center justify-between gap-4">
        <div class="min-w-0">
          <p class="text-sm">{$t('settings.streamer')}</p>
          <p class="text-xs text-muted">
            {$t('settings.streamerDesc')}
          </p>
        </div>
        <button
          type="button"
          role="switch"
          aria-checked={$streamerMode}
          aria-label="Streamer mode"
          onclick={() => streamerMode.toggle()}
          class="relative h-6 w-11 shrink-0 rounded-full transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus {$streamerMode
            ? 'bg-accent'
            : 'bg-surface-inset'}"
        >
          <span
            class="absolute top-0.5 h-5 w-5 rounded-full bg-surface shadow-soft transition-[left] {$streamerMode
              ? 'left-[1.375rem]'
              : 'left-0.5'}"
          ></span>
        </button>
      </div>
    </Surface>

    <!-- Dashboard -->
    <Surface class="p-5">
      <h2 class="mb-3 text-sm font-semibold">{$t('settings.dashboard')}</h2>
      <div class="flex items-center justify-between gap-4">
        <div>
          <p class="text-sm">{$t('settings.refresh')}</p>
          <p class="text-xs text-muted">{$t('settings.refreshDesc')}</p>
        </div>
        <div class="flex flex-wrap justify-end gap-1 rounded-xl bg-surface-inset p-1">
          {#each REFRESH_OPTIONS as secs (secs)}
            <button
              type="button"
              class="{seg} tabular-nums {segState($refreshInterval === secs)}"
              aria-pressed={$refreshInterval === secs}
              onclick={() => refreshInterval.set(secs)}
            >
              {formatInterval(secs)}
            </button>
          {/each}
        </div>
      </div>
    </Surface>

    <!-- Window: the tray keeps sessions and tunnels up with no window on screen. macOS
         has no minimize event to act on, and keeps minimized windows in the Dock. -->
    <Surface class="p-5">
      <h2 class="mb-3 text-sm font-semibold">{$t('settings.window')}</h2>
      <div class="space-y-4">
        {#if !isMac}
          {@render traySwitch(
            $t('tray.minimize'),
            $traySupport.available && !$traySupport.minimize
              ? $t('tray.minimizeUnsupported')
              : $t('tray.minimizeDesc'),
            $trayBehavior.minimizeToTray && $traySupport.minimize,
            $traySupport.minimize,
            () => trayBehavior.update({ minimizeToTray: !$trayBehavior.minimizeToTray })
          )}
        {/if}
        {@render traySwitch(
          isMac ? $t('tray.closeMac') : $t('tray.close'),
          'Closing the window keeps OmnySSH running — terminals, transfers and tunnels stay connected. Quit from the icon.',
          $trayBehavior.closeToTray && $traySupport.available,
          $traySupport.available,
          () => trayBehavior.update({ closeToTray: !$trayBehavior.closeToTray })
        )}
        {#if !$traySupport.available}
          <p class="text-xs text-status-warn">
            {$t('tray.unavailable')}
          </p>
        {:else if $trayBehavior.minimizeToTray || $trayBehavior.closeToTray}
          <!-- Some desktops keep tray icons out of sight (GNOME without the AppIndicator
               extension, an overflow menu); a second launch always finds the window. -->
          <p class="text-xs text-muted">
            {$t('tray.hidden')}
          </p>
        {/if}
        {@render traySwitch(
          $t('tray.askQuit'),
          $t('tray.askQuitDesc'),
          $confirmQuit,
          true,
          () => confirmQuit.toggle()
        )}
      </div>
    </Surface>

    <!-- Updates -->
    <Surface class="p-5">
      <h2 class="mb-3 text-sm font-semibold">{$t('settings.updates')}</h2>
      <div class="space-y-4">
        <div class="flex items-center justify-between gap-4">
          <div>
            <p class="text-sm">{$t('settings.checkOnStartup')}</p>
            <p class="text-xs text-muted">{$t('settings.checkOnStartupDesc')}</p>
          </div>
          <button
            type="button"
            role="switch"
            aria-checked={updateConfig?.checkOnStartup ?? false}
            aria-label="Check for updates on startup"
            disabled={!updateConfig}
            onclick={toggleCheckOnStartup}
            class="relative h-6 w-11 shrink-0 rounded-full transition disabled:opacity-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus {updateConfig?.checkOnStartup
              ? 'bg-accent'
              : 'bg-surface-inset'}"
          >
            <span
              class="absolute top-0.5 h-5 w-5 rounded-full bg-surface shadow-soft transition-[left] {updateConfig?.checkOnStartup
                ? 'left-[1.375rem]'
                : 'left-0.5'}"
            ></span>
          </button>
        </div>

        <div class="flex items-center justify-between gap-4 border-t border-default pt-4">
          <div class="min-w-0">
            <p class="text-sm">{$t('settings.manualCheck')}</p>
            <p class="text-xs text-muted">
              {#if check.kind === 'checking'}Checking…
              {:else if check.kind === 'upToDate'}You're on the latest version.
              {:else if check.kind === 'available'}Version {check.version} is available.
              {:else if check.kind === 'error'}{check.message}
              {:else}{$t('settings.manualCheckDesc')}
              {/if}
            </p>
          </div>
          <button
            type="button"
            class="inline-flex shrink-0 items-center gap-1.5 rounded-full border border-strong px-4 py-1.5 text-sm text-fg transition hover:bg-accent hover:text-accent-fg disabled:opacity-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus"
            disabled={check.kind === 'checking'}
            onclick={checkNow}
          >
            <Icon name="refresh" size={14} />
            {$t('updates.checkNow')}
          </button>
        </div>
      </div>
    </Surface>

    <!-- Assistant: an OpenAI-compatible endpoint and an in-app key. The key never
         comes back to this screen — only its mask — so the field stays empty unless
         the user is replacing it. -->
    <Surface class="p-5">
      <h2 class="mb-3 text-sm font-semibold">{$t('settings.assistant')}</h2>
      {#if ai}
        <div class="space-y-4">
          <div class="flex items-center justify-between gap-4">
            <div class="min-w-0">
              <p class="text-sm">{$t('settings.enableAssistant')}</p>
              <p class="text-xs text-muted">
                {$t('settings.enableAssistantDesc')}
              </p>
            </div>
            <button
              type="button"
              role="switch"
              aria-checked={ai.enabled}
              aria-label="Enable the assistant"
              class="relative h-6 w-11 shrink-0 rounded-full transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus {ai.enabled
                ? 'bg-accent'
                : 'bg-surface-inset'}"
              onclick={() => {
                if (ai) void saveAi({ enabled: !ai.enabled });
              }}
            >
              <span
                class="absolute top-0.5 h-5 w-5 rounded-full bg-surface shadow-soft transition-[left] {ai.enabled
                  ? 'left-[1.375rem]'
                  : 'left-0.5'}"
              ></span>
            </button>
          </div>

          <div class="grid gap-3 border-t border-default pt-4 sm:grid-cols-2">
            <label class="block">
              <span class="mb-1 block text-xs text-muted">{$t('settings.endpoint')}</span>
              <input
                class="w-full rounded-lg bg-surface-inset px-3 py-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-focus"
                bind:value={ai.baseUrl}
                spellcheck="false"
                placeholder="https://api.deepseek.com/v1"
              />
            </label>
            <label class="block">
              <span class="mb-1 block text-xs text-muted">{$t('settings.model')}</span>
              <input
                class="w-full rounded-lg bg-surface-inset px-3 py-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-focus"
                bind:value={ai.model}
                spellcheck="false"
                placeholder="deepseek-chat"
              />
            </label>
          </div>

          <label class="block">
            <span class="mb-1 block text-xs text-muted">
              {$t('settings.apiKey')}

              {#if ai.hasKey}
                ({$t('settings.apiKeySaved')}: {ai.maskedKey})
              {:else}
                ({$t('settings.apiKeyNotSet')})
              {/if}
            </span>
            <input
              class="w-full rounded-lg bg-surface-inset px-3 py-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-focus"
              type="password"
              bind:value={aiKey}
              autocomplete="off"
              spellcheck="false"
              placeholder={ai.hasKey ? $t('settings.apiKeyKeep') : 'sk-...'}
            />
            <span class="mt-1 block text-[11px] text-muted">{$t('settings.apiKeyHint')}</span>
          </label>

          <div class="flex items-center justify-between gap-4 border-t border-default pt-4">
            <div class="min-w-0">
              <p class="text-sm">{$t('settings.approval')}</p>
              <p class="text-xs text-muted">
                {$t('settings.approvalDesc')}
              </p>
            </div>
            <div class="flex shrink-0 gap-1 rounded-xl bg-surface-inset p-1">
              {#each approvalOptions as option (option.value)}
                <button
                  type="button"
                  class="{seg} {segState(ai.approval === option.value)}"
                  onclick={() => saveAi({ approval: option.value })}
                >
                  {$t(option.labelKey)}
                </button>
              {/each}
            </div>
          </div>

          <div class="grid gap-3 border-t border-default pt-4 sm:grid-cols-2">
            <label class="block">
              <span class="mb-1 block text-xs text-muted">{$t('settings.rounds')}</span>
              <input
                type="number"
                min="1"
                max="32"
                class="w-full rounded-lg bg-surface-inset px-3 py-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-focus"
                bind:value={ai.maxToolRounds}
              />
            </label>
            <label class="block">
              <span class="mb-1 block text-xs text-muted">{$t('settings.timeout')}</span>
              <input
                type="number"
                min="5"
                max="3600"
                class="w-full rounded-lg bg-surface-inset px-3 py-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-focus"
                bind:value={ai.commandTimeoutSecs}
              />
            </label>
          </div>

          <div class="grid gap-3 border-t border-default pt-4 sm:grid-cols-2">
            <label class="block">
              <span class="mb-1 block text-xs text-muted">{$t('settings.maxTokens')}</span>
              <input
                type="number"
                min="0"
                max="200000"
                class="w-full rounded-lg bg-surface-inset px-3 py-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-focus"
                bind:value={ai.maxTokens}
              />
              <span class="mt-1 block text-[11px] text-muted">{$t('settings.maxTokensDesc')}</span>
            </label>
            <label class="block">
              <span class="mb-1 block text-xs text-muted">{$t('settings.contextLimit')}</span>
              <input
                type="number"
                min="0"
                max="2000000"
                class="w-full rounded-lg bg-surface-inset px-3 py-2 text-sm text-fg outline-none focus-visible:ring-2 focus-visible:ring-focus"
                bind:value={ai.contextLimit}
              />
              <span class="mt-1 block text-[11px] text-muted">{$t('settings.contextLimitDesc')}</span>
            </label>
          </div>

          <div class="flex items-center justify-between gap-4 border-t border-default pt-4">
            <div class="min-w-0">
              <p class="text-sm">{$t('settings.reasoning')}</p>
              <p class="text-xs text-muted">{$t('settings.reasoningDesc')}</p>
            </div>
            <div class="flex shrink-0 gap-1 rounded-xl bg-surface-inset p-1">
              {#each reasoningOptions as option (option.value)}
                <button
                  type="button"
                  class="{seg} {segState(ai.reasoningEffort === option.value)}"
                  onclick={() => saveAi({ reasoningEffort: option.value })}
                >
                  {$t(option.labelKey)}
                </button>
              {/each}
            </div>
          </div>

          <div class="flex items-center gap-2 border-t border-default pt-4">
            <button
              type="button"
              class="rounded-full bg-accent px-4 py-1.5 text-sm text-accent-fg disabled:opacity-50"
              disabled={aiBusy}
              onclick={() => saveAi()}>{$t('settings.save')}</button
            >
            <button
              type="button"
              class="inline-flex items-center gap-1.5 rounded-full border border-strong px-4 py-1.5 text-sm text-fg transition hover:bg-accent hover:text-accent-fg disabled:opacity-50"
              disabled={aiBusy}
              onclick={testAi}>{$t('settings.test')}</button
            >
            {#if aiStatus}<span class="text-xs text-muted">{aiStatus}</span>{/if}
            {#if aiError}<span class="text-xs text-status-crit">{aiError}</span>{/if}
          </div>
        </div>
      {:else}
        <p class="text-xs text-muted">{$t('settings.loading')}</p>
      {/if}
    </Surface>

    <!-- About: selectable, so the version can be pasted into a bug report -->
    {#if version}
      <Surface class="p-5">
        <h2 class="mb-3 text-sm font-semibold">{$t('settings.about')}</h2>
        <div class="flex items-center justify-between gap-4">
          <p class="text-sm">{$t('settings.version')}</p>
          <p class="select-text text-sm tabular-nums text-muted">{version}</p>
        </div>
      </Surface>
    {/if}
  </div>
</section>

{#snippet traySwitch(
  label: string,
  hint: string,
  on: boolean,
  enabled: boolean,
  toggle: () => void
)}
  <div class="flex items-center justify-between gap-4">
    <div class="min-w-0">
      <p class="text-sm">{label}</p>
      <p class="text-xs text-muted">{hint}</p>
    </div>
    <button
      type="button"
      role="switch"
      aria-checked={on}
      aria-label={label}
      disabled={!enabled}
      onclick={toggle}
      class="relative h-6 w-11 shrink-0 rounded-full transition disabled:opacity-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-focus {on
        ? 'bg-accent'
        : 'bg-surface-inset'}"
    >
      <span
        class="absolute top-0.5 h-5 w-5 rounded-full bg-surface shadow-soft transition-[left] {on
          ? 'left-[1.375rem]'
          : 'left-0.5'}"
      ></span>
    </button>
  </div>
{/snippet}
