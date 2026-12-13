import { describe, expect, it } from 'vitest';
import { escapeHtml, renderInline, renderMarkdown } from './render';

describe('escapeHtml', () => {
  it('escapes the five HTML-significant characters', () => {
    expect(escapeHtml('a & b < c > d " e')).toBe('a &amp; b &lt; c &gt; d &quot; e');
  });
});

describe('renderInline', () => {
  it('renders bold, italic and inline code', () => {
    expect(renderInline('**bold**')).toBe('<strong>bold</strong>');
    expect(renderInline('*it*')).toBe('<em>it</em>');
    expect(renderInline('`x < y`')).toBe('<code>x &lt; y</code>');
    expect(renderInline('~~gone~~')).toBe('<del>gone</del>');
  });

  it('turns single newlines into <br>', () => {
    expect(renderInline('a\nb')).toBe('a<br>b');
  });

  it('escapes raw HTML instead of emitting it', () => {
    expect(renderInline('<img src=x onerror=alert(1)>')).toBe(
      '&lt;img src=x onerror=alert(1)&gt;'
    );
  });

  it('keeps http(s)/mailto links but drops javascript: URLs', () => {
    expect(renderInline('[home](https://example.com)')).toContain('href="https://example.com"');
    const js = renderInline('[x](javascript:alert(1))');
    expect(js).not.toContain('href=');
    expect(js).toContain('x');
  });
});

describe('renderMarkdown', () => {
  it('renders headings and paragraphs', () => {
    const html = renderMarkdown('# Title\n\nhello **world**');
    expect(html).toContain('<h1>Title</h1>');
    expect(html).toContain('<p>hello <strong>world</strong></p>');
  });

  it('renders a GitHub-style table with header and body cells', () => {
    const md = [
      '| 组件 | 版本 |',
      '|------|------|',
      '| Docker Engine | 28.5.1 |',
      '| API | 1.51 |'
    ].join('\n');
    const html = renderMarkdown(md);
    expect(html).toContain('<table>');
    expect(html).toContain('<th>组件</th>');
    expect(html).toContain('<th>版本</th>');
    expect(html).toContain('<td>Docker Engine</td>');
    expect(html).toContain('<td>28.5.1</td>');
  });

  it('renders fenced code verbatim and escaped', () => {
    const html = renderMarkdown('```sh\nls & pwd\n```');
    expect(html).toContain('<pre><code class="language-sh">');
    expect(html).toContain('ls &amp; pwd');
  });

  it('renders unordered and ordered lists', () => {
    expect(renderMarkdown('- one\n- two')).toBe('<ul><li>one</li><li>two</li></ul>');
    expect(renderMarkdown('1. a\n2. b')).toBe('<ol><li>a</li><li>b</li></ol>');
  });

  it('never emits a raw <script> from model text', () => {
    const html = renderMarkdown('<script>alert(1)</script>');
    expect(html).not.toContain('<script>');
    expect(html).toContain('&lt;script&gt;');
  });
});
