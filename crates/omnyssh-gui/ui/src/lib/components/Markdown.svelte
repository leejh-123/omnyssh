<script lang="ts">
  // Renders one assistant message as Markdown. `renderMarkdown` escapes all model
  // text and emits only a fixed tag set, so `{@html}` here is safe by construction.
  // Link clicks are intercepted: a model-authored URL opens in the user's browser
  // (tauri-plugin-opener) instead of navigating the webview away from the app.
  import { renderMarkdown } from '$lib/markdown/render';
  import { openExternal } from '$lib/ipc/openExternal';

  let { source }: { source: string } = $props();

  const html = $derived(renderMarkdown(source));

  // A delegated listener (an action, not a template `onclick`) keeps the a11y lint
  // happy on a non-interactive container while still routing links out of the app.
  function interceptLinks(node: HTMLElement): { destroy(): void } {
    function onClick(event: MouseEvent): void {
      // Text in the panel is selectable now; a drag that ends on a link still fires a
      // click, so never treat an in-progress selection as "open this link".
      const selection = window.getSelection();
      if (selection && selection.toString().length > 0) return;
      const anchor = (event.target as HTMLElement | null)?.closest('a');
      if (!anchor) return;
      const href = anchor.getAttribute('href') ?? '';
      if (!/^https?:\/\//i.test(href)) return;
      event.preventDefault();
      void openExternal(href).catch(() => {
        /* the status bar surfaces failures elsewhere; ignore a blocked open */
      });
    }
    node.addEventListener('click', onClick);
    return {
      destroy(): void {
        node.removeEventListener('click', onClick);
      }
    };
  }
</script>

<div class="md" use:interceptLinks>{@html html}</div>

<style>
  .md {
    line-height: 1.6;
    overflow-wrap: anywhere;
  }
  .md :global(p) {
    margin: 0.5rem 0;
  }
  .md :global(p:first-child) {
    margin-top: 0;
  }
  .md :global(p:last-child) {
    margin-bottom: 0;
  }
  .md :global(h1),
  .md :global(h2),
  .md :global(h3),
  .md :global(h4),
  .md :global(h5),
  .md :global(h6) {
    margin: 0.85rem 0 0.4rem;
    font-weight: 600;
    line-height: 1.3;
  }
  .md :global(h1) {
    font-size: 1.3rem;
  }
  .md :global(h2) {
    font-size: 1.18rem;
  }
  .md :global(h3) {
    font-size: 1.08rem;
  }
  .md :global(h4),
  .md :global(h5),
  .md :global(h6) {
    font-size: 1rem;
  }
  .md :global(ul),
  .md :global(ol) {
    margin: 0.5rem 0;
    padding-left: 1.3rem;
  }
  .md :global(ul) {
    list-style: disc;
  }
  .md :global(ol) {
    list-style: decimal;
  }
  .md :global(li) {
    margin: 0.2rem 0;
  }
  .md :global(li > p) {
    margin: 0.2rem 0;
  }
  .md :global(code) {
    font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
    font-size: 0.9em;
    background: var(--surface-inset);
    padding: 0.1rem 0.34rem;
    border-radius: 6px;
  }
  .md :global(pre) {
    margin: 0.6rem 0;
    padding: 0.75rem 0.85rem;
    background: var(--surface-inset);
    border: 1px solid var(--border);
    border-radius: 10px;
    overflow-x: auto;
  }
  .md :global(pre code) {
    background: transparent;
    padding: 0;
    border-radius: 0;
    font-size: 0.85rem;
    white-space: pre;
  }
  .md :global(blockquote) {
    margin: 0.6rem 0;
    padding: 0.1rem 0.8rem;
    border-left: 3px solid var(--border-strong);
    color: var(--text-muted);
  }
  .md :global(hr) {
    margin: 0.9rem 0;
    border: 0;
    border-top: 1px solid var(--border);
  }
  .md :global(a) {
    color: inherit;
    text-decoration: underline;
    text-underline-offset: 2px;
  }
  .md :global(a:hover) {
    opacity: 0.8;
  }
  .md :global(table) {
    display: block;
    max-width: 100%;
    margin: 0.6rem 0;
    overflow-x: auto;
    border-collapse: collapse;
  }
  .md :global(th),
  .md :global(td) {
    padding: 0.32rem 0.6rem;
    border: 1px solid var(--border);
    text-align: left;
    vertical-align: top;
  }
  .md :global(th) {
    background: var(--surface-raised);
    font-weight: 600;
  }
  .md :global(strong) {
    font-weight: 600;
  }
  .md :global(em) {
    font-style: italic;
  }
  .md :global(del) {
    text-decoration: line-through;
    opacity: 0.75;
  }
</style>
