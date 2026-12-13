// A small, dependency-free Markdown renderer for the assistant's replies.
//
// It is deliberately a *safe* renderer: every piece of model text is HTML-escaped
// and only a fixed set of tags is ever emitted, so the result can be dropped into
// `{@html}` without a DOM sanitizer (and without an SSR/window shim). It covers the
// subset an LLM actually writes in chat — paragraphs, line breaks, headings, bold,
// italic, strikethrough, inline code, fenced code, lists, blockquotes, rules, links
// and GitHub-style tables.
//
// Output is a string; `Markdown.svelte` renders it and intercepts link clicks so a
// model-authored URL opens in the user's browser, never navigates the webview.

/** Escape text destined for element content or a quoted attribute value. */
export function escapeHtml(text: string): string {
  return text
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

/** Only http(s)/mailto links survive; anything else (e.g. `javascript:`) is dropped. */
function safeHref(url: string): string | null {
  const trimmed = url.trim();
  return /^(https?:\/\/|mailto:)/i.test(trimmed) ? escapeHtml(trimmed) : null;
}

/** Render inline spans (bold/italic/code/links/… ) inside one block of text. */
export function renderInline(source: string): string {
  let out = '';
  let i = 0;
  const n = source.length;
  while (i < n) {
    const ch = source[i];

    if (ch === '`') {
      const end = source.indexOf('`', i + 1);
      if (end !== -1) {
        out += `<code>${escapeHtml(source.slice(i + 1, end))}</code>`;
        i = end + 1;
        continue;
      }
    }

    if (ch === '[') {
      const link = /^\[([^\]]*)\]\(([^)\s]+)\)/.exec(source.slice(i));
      if (link) {
        const label = renderInline(link[1]);
        const href = safeHref(link[2]);
        out += href
          ? `<a href="${href}" target="_blank" rel="noopener noreferrer">${label}</a>`
          : label;
        i += link[0].length;
        continue;
      }
    }

    if (source.startsWith('**', i) || source.startsWith('__', i)) {
      const mark = source.slice(i, i + 2);
      const end = source.indexOf(mark, i + 2);
      if (end !== -1) {
        out += `<strong>${renderInline(source.slice(i + 2, end))}</strong>`;
        i = end + 2;
        continue;
      }
    }

    if (source.startsWith('~~', i)) {
      const end = source.indexOf('~~', i + 2);
      if (end !== -1) {
        out += `<del>${renderInline(source.slice(i + 2, end))}</del>`;
        i = end + 2;
        continue;
      }
    }

    if (ch === '*' || ch === '_') {
      const end = source.indexOf(ch, i + 1);
      if (end > i + 1) {
        out += `<em>${renderInline(source.slice(i + 1, end))}</em>`;
        i = end + 1;
        continue;
      }
    }

    if (ch === '\n') {
      out += '<br>';
      i += 1;
      continue;
    }

    out += escapeHtml(ch);
    i += 1;
  }
  return out;
}

function splitRow(line: string): string[] {
  let text = line.trim();
  if (text.startsWith('|')) text = text.slice(1);
  if (text.endsWith('|')) text = text.slice(0, -1);
  return text.split('|').map((cell) => cell.trim());
}

function isTableSeparator(line: string | undefined): boolean {
  if (line === undefined) return false;
  const cells = splitRow(line);
  return cells.length > 0 && cells.every((cell) => /^:?-{1,}:?$/.test(cell));
}

function renderTable(header: string[], rows: string[][]): string {
  const head = header.map((cell) => `<th>${renderInline(cell)}</th>`).join('');
  const body = rows
    .map((row) => {
      const cells = header.map((_, idx) => `<td>${renderInline(row[idx] ?? '')}</td>`).join('');
      return `<tr>${cells}</tr>`;
    })
    .join('');
  return `<table><thead><tr>${head}</tr></thead><tbody>${body}</tbody></table>`;
}

const FENCE = /^\s*(?:```|~~~)\s*([\w+-]*)\s*$/;
const HEADING = /^(#{1,6})\s+(.*)$/;
const RULE = /^\s*([-*_])(?:\s*\1){2,}\s*$/;
const QUOTE = /^\s*>\s?/;
const UL = /^\s*[-*+]\s+/;
const OL = /^\s*\d+[.)]\s+/;

/** True when `line` starts a non-paragraph block (used to end a paragraph run). */
function startsBlock(line: string, next: string | undefined): boolean {
  return (
    FENCE.test(line) ||
    HEADING.test(line) ||
    RULE.test(line) ||
    QUOTE.test(line) ||
    UL.test(line) ||
    OL.test(line) ||
    (line.includes('|') && isTableSeparator(next))
  );
}

/** Render a full Markdown document to escaped HTML. */
export function renderMarkdown(source: string): string {
  const lines = source.replace(/\r\n?/g, '\n').split('\n');
  const blocks: string[] = [];
  let i = 0;
  const blank = (line: string) => line.trim() === '';

  while (i < lines.length) {
    const line = lines[i];
    if (blank(line)) {
      i += 1;
      continue;
    }

    const fence = FENCE.exec(line);
    if (fence) {
      const marker = fence[1] === '' ? '' : fence[0].includes('~~~') ? '~~~' : '```';
      const lang = fence[1];
      i += 1;
      const buf: string[] = [];
      while (i < lines.length && !new RegExp(`^\\s*${marker}\\s*$`).test(lines[i])) {
        buf.push(lines[i]);
        i += 1;
      }
      if (i < lines.length) i += 1; // closing fence
      const cls = lang ? ` class="language-${escapeHtml(lang)}"` : '';
      blocks.push(`<pre><code${cls}>${escapeHtml(buf.join('\n'))}</code></pre>`);
      continue;
    }

    const heading = HEADING.exec(line);
    if (heading) {
      const level = heading[1].length;
      blocks.push(`<h${level}>${renderInline(heading[2].trim())}</h${level}>`);
      i += 1;
      continue;
    }

    if (RULE.test(line)) {
      blocks.push('<hr>');
      i += 1;
      continue;
    }

    if (QUOTE.test(line)) {
      const buf: string[] = [];
      while (i < lines.length && QUOTE.test(lines[i])) {
        buf.push(lines[i].replace(QUOTE, ''));
        i += 1;
      }
      blocks.push(`<blockquote>${renderMarkdown(buf.join('\n'))}</blockquote>`);
      continue;
    }

    if (line.includes('|') && isTableSeparator(lines[i + 1])) {
      const header = splitRow(line);
      i += 2;
      const rows: string[][] = [];
      while (i < lines.length && !blank(lines[i]) && lines[i].includes('|')) {
        rows.push(splitRow(lines[i]));
        i += 1;
      }
      blocks.push(renderTable(header, rows));
      continue;
    }

    if (UL.test(line)) {
      const items: string[] = [];
      while (i < lines.length && UL.test(lines[i])) {
        items.push(renderInline(lines[i].replace(UL, '')));
        i += 1;
      }
      blocks.push(`<ul>${items.map((item) => `<li>${item}</li>`).join('')}</ul>`);
      continue;
    }

    if (OL.test(line)) {
      const items: string[] = [];
      while (i < lines.length && OL.test(lines[i])) {
        items.push(renderInline(lines[i].replace(OL, '')));
        i += 1;
      }
      blocks.push(`<ol>${items.map((item) => `<li>${item}</li>`).join('')}</ol>`);
      continue;
    }

    // Paragraph: consume until a blank line or the start of another block.
    const buf: string[] = [line];
    i += 1;
    while (i < lines.length && !blank(lines[i]) && !startsBlock(lines[i], lines[i + 1])) {
      buf.push(lines[i]);
      i += 1;
    }
    blocks.push(`<p>${renderInline(buf.join('\n'))}</p>`);
  }

  return blocks.join('\n');
}
