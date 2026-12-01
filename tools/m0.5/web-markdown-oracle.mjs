import assert from 'node:assert/strict';
import { writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

const [installation, report] = process.argv.slice(2);
assert.ok(installation && report, 'Pass a locked DSH install and an output path.');
const require = createRequire(join(resolve(installation), 'package.json'));
assert.equal(require('@deepseek-ai/dsh-tool-web/package.json').version, '0.2.2-rc.5');
const { formatFetchOutput, fetchMetaFromValue, DEFAULT_FETCH_MAX_OUTPUT_CHARS: cap } =
  await import(pathToFileURL(require.resolve('@deepseek-ai/dsh-tool-web')));
const samples = {
  plain: ' plain text 🦀\n  and another line',
  heading: '<main><h1>Fixture HTML</h1><p><strong>测试正文 🦀</strong></p></main>',
  document: '<!doctype html><html lang="en"><head><title>Title block</title><meta charset="utf-8"></head><body><main><h1>Body</h1><p>Paragraph</p></main></body></html>',
  hidden: '<main><h1>Visible 中文 🦀</h1><p>Rock &amp; roll</p><script>hidden-script</script><style>hidden-style</style><div hidden>hidden-attribute</div><em aria-hidden="TRUE">hidden-aria</em><p style="visibility: collapse !important">hidden-css</p><p>Retained text</p></main>',
  inline_hidden: '<p>one <span hidden>do not show</span> two <span style="display:none">skip</span> three</p>',
  escaped: '<p>1. a * b ** c _ d [item] [ ] # title + plus - minus `tick` x &lt; y &gt; z \\ slash ~~~~</p>',
  leading_punctuation: '<p># Heading</p><p>- Item</p><p>1. Item</p><p>&gt; quote</p><p>--- line</p><p>+ item</p>',
  entities: '<p>&nbsp; &lt; &gt; &quot; &apos; &thinsp; &#38; &#x1f980; &euro; &notanentity;</p>',
  non_html_spaces: '<p>word&nbsp;next&nbsp;&nbsp;<em> end </em> following&#160;</p>',
  whitespace: '<main> \n <p>  Testing   with a newline\n and tab\t</p> <p>Air <span> <b> bold </b></span> head  </p></main>',
  malformed: '<main><p>First optional closing tag<p>Second <em>malformed paragraph</main>',
  emphasis: '<p>Plain <em>soft</em> and <i>italics</i> with <strong>bold and <em>soft</em></strong>.</p>',
  flanking: '<p>one<b>two</b>three and a<em>literal</em>x with <i>(word)</i>.</p>',
  unsupported_formatting: '<p><mark>Highlight</mark> <sup>2</sup> <sub>3</sub> <small>small</small><u>underline</u></p>',
  line_break: '<p>Alpha<br>Beta</p><hr><p>&gt;gamma</p>',
  blockquote: '<blockquote><p>A lesson</p><p>Another line</p><blockquote>Nested</blockquote></blockquote>',
  list: '<ul><li>A list</li><li>Second</li></ul><ol start="8"><li>Eight</li><li>Nine</li><li>Ten</li></ol>',
  nested_lists: '<ul><li>A <ul><li>nested ul</li></ul></li><li><p>Paragraph</p><p>Second paragraph</p><ol><li>Nested ol</li></ol></li></ul>',
  task_list: '<ul><li><input type="checkbox" checked disabled> completed</li><li><input type="checkbox"> open</li></ul>',
  links: '<p><a href="/docs">relative</a> <a href="https://example.invalid/?a=1&amp;b=2" title="quoted &quot;title&quot;">safe</a> <a href="https://example.invalid/a(b) and c">spacing</a></p>',
  images: '<p><img src="img.png" alt="Bracket [text]" title="Image &quot;title&quot;"> <a rel="noopener" href="#other">jump</a></p>',
  code: '<pre><code class="language-rust">fn main() {\n    println!(&quot;a&quot;);\n}\n</code></pre><p><code>inline</code> vs <code>take `` code</code>.</p>',
  pre: '<pre>  no language\n   indentation\n</pre><pre><code> code with fences\n```\n</code></pre>',
  table: '<table><thead><tr><th>Heading</th><th>Value</th></tr></thead><tbody><tr><td>row label</td><td><strong>bold</strong> | <del>removed</del></td></tr></tbody></table>',
  table_irregular: '<table><caption>Caption</caption><tr><td rowspan="100000">A</td><td>cell B</td></tr><tr><td>C</td><td>D</td></tr></table>',
  table_align: '<table><tr><th align="left">A</th><th style="text-align:right">B</th></tr><tr><td>x</td><td>y<br>z</td></tr></table>',
  table_mixed_chain: '<main><table><tr><th>Heading</th></tr><tr><td>fixture-http-text</td></tr></table></main>',
  table_headerless: '<table><tr><td>one</td><td align="center">two</td></tr><tr><td>三</td><td align="center">🦀</td></tr></table>',
  table_blank_cells: '<table><tr><th>A</th><th>B</th></tr><tr><td></td><td>x</td></tr><tr><td>y</td><td>&nbsp;</td></tr></table>',
  table_blank_row: '<table><thead><tr><th>A</th><th>B</th></tr></thead><tbody><tr><td> </td><td></td></tr><tr><td>1</td><td>2</td></tr></tbody></table>',
  table_single: '<p>before</p><table><tr><td>one cell</td></tr></table><p>after</p>',
  table_single_heading: '<p>before</p><table><tr><th>one head</th></tr></table><p>after</p>',
  table_caption_spans: '<table><caption> Cases &amp; data </caption><colgroup><col><col></colgroup><tr><th colspan="100000000">A</th><th>B</th></tr><tr><td rowspan="2">x</td><td>y</td></tr></table>',
  table_footer: '<table><thead><tr><th>A</th><th>B</th></tr></thead><tbody><tr><td>one</td><td>two</td></tr></tbody><tfoot><tr><td>three</td><td>four</td></tr></tfoot></table>',
  table_inline_blocks: '<table> \n <thead><tr><th>Value</th></tr></thead><tbody><tr><!-- comment --><td><p>A <a href="/a(b)">link</a></p><p>some <span hidden>hidden</span> <em>emphasis</em></p></td></tr></tbody></table>',
  table_unusual_alignment: '<table><tr><td style="text-align: RIGHT">1</td><td align="unknown">2</td></tr><tr><td align="left">3</td><td>4</td></tr></table>',
  table_css_precedence: '<table><tr><th style="color: red; text-align:left; text-align:right">A</th><th align="left" style="text-align:right">B</th></tr><tr><td>x</td><td>y</td></tr></table>',
  table_css_important: '<table><tr><th style="text-align:center !important; text-align:right">A</th><th style="text-align: left !important">B</th></tr><tr><td>x</td><td>y</td></tr></table>',
  table_css_late_invalid: '<table><tr><th style="text-align:center; text-align:">A</th><th style="text-align: initial">B</th></tr><tr><td>x</td><td>y</td></tr></table>',
  table_empty_head: '<table><thead></thead><tbody><tr><th>A</th><th>B</th></tr><tr><td>x</td><td>y</td></tr></tbody></table>',
  table_ragged: '<table><tr><th>A</th><th>B</th></tr><tr><td>short</td></tr></table>',
  table_structural_hidden: '<table><tr><th>A</th></tr><tr hidden><td>hidden row</td></tr></table>',
  table_nested: '<table><tr><td><table><tr><td>nested</td></tr></table></td></tr></table>',
  table_code: '<table><tr><th>A</th></tr><tr><td><code>a | ` x</code></td></tr></table>',
  table_code_block: '<table><tr><th>A</th></tr><tr><td><pre><code>block</code></pre></td></tr></table>',
  table_list: '<table><tr><td><ul><li>bullet</li></ul></td></tr></table>',
  table_mixed_complex: '<table><tr><th>Heading</th></tr><tr><td><ul><li>fixture-http-text</li></ul>\n'
    + '    <table><tr><td>Nested value</td></tr></table></td></tr></table>',
  table_nested_header: '<table><tr><th>A</th><th>B</th></tr><tr><td colspan="3"><table><tr><th>C</th></tr>'
    + '<tr><td>one</td></tr></table></td><td>two</td></tr></table>',
  table_html_entities: '<table data-label="a &amp; b &gt; &lt; &quot;"><tr><td><ol start="2"><li> A&nbsp;&lt; B </li>'
    + '<li><input type="checkbox" checked> 🦀 <em> café </em></li></ol><!-- omitted --></td></tr></table>',
  table_existing_wrapper: '<p>before</p><div class="other joplin-table-wrapper"><section><table><tr><td>'
    + '<blockquote>quote</blockquote></td></tr></table></section></div><p>after</p>',
  table_nested_wrapper: '<div class="joplin-table-wrapper"><div class="other"><table><tr><td>'
    + '<h2>inner heading</h2></td></tr></table></div></div>',
  table_html_hidden: '<table><tr><td><ul><li>visible</li></ul><p aria-hidden="true">hidden table cell</p></td></tr></table>',
  table_nested_code: '<table><tr><th>A</th></tr><tr><td><table><tr><td><pre><code class="language-js">const a = 1;\n'
    + '  a &lt; 2;\n</code></pre></td></tr></table></td></tr></table>',
  stale_markup: '<main><p>before <iframe>skipped</iframe> after <span>kept</span></p><template><b>skipped</b></template><noscript>also excluded</noscript></main>',
  semantic_blocks: '<article><header>Header</header><aside>Aside</aside><section><p>Section</p></section><footer>Footer</footer></article>',
  comments: '<p>first<!-- comment --> second</p><p>third&amp;fourth&#32;<em>italic</em></p>',
  details: '<details open><summary>Summary text</summary><p>Body text</p></details><dl><dt>Term</dt><dd>Definition</dd></dl>',
};
if (process.env.DSHR_HTML_GENERATED === '1') {
  const surround = ['', 'word ', ' word', '&nbsp;', 'a<br> ', '<img src="a.png"> ', '<span>outside </span>', '<p>outside</p>'];
  const inner = ['', 'word', ' leading ', '  ', 'before <em>em</em> after', ' &nbsp; text&nbsp; ', '5. text &amp; _'];
  for (const name of ['b', 'span', 'p', 'h2', 'a href="/a"', 'del', 'code', 'span hidden', 'span style="display: none;"']) {
    const tag = name.split(' ')[0];
    for (const [i, prefix] of surround.entries()) {
      for (const [j, suffix] of surround.entries()) {
        for (const [k, text] of inner.entries()) {
          samples[[name, i, j, k].join(':')] = '<main>' + prefix + '<' + name + '>' + text + '</' + tag + '>' + suffix + '</main>';
        }
      }
    }
  }
  const contents = ['', ' A ', '&nbsp;', '🦀', 'a || b', '<b>B</b>', 'a<br>b', '<p>one</p><p>two</p>'];
  for (const [i, first] of contents.entries()) {
    for (const [j, second] of contents.entries()) {
      for (const header of ['th', 'td']) {
        samples[['table-generated', i, j, header].join(':')] =
          '<p>before</p><table><tr><' + header + ' align="center">' + first + '</' + header + '><'
          + header + '>' + second + '</' + header + '></tr><tr><td>' + second
          + '</td><td style="text-align:right">' + first + '</td></tr></table><p>after</p>';
      }
    }
  }
  const complexCells = [
    '<ul><li>one <em>word</em></li><li>two</li></ul>',
    '<ol start="3"><li>  Café &amp; 🦀</li></ol>',
    '<table><tr><td>nested&nbsp;value</td></tr></table>',
    '<table><tr><th>Nested</th></tr><tr><td>a | b</td></tr></table>',
    '<pre><code class="language-js">let x = 1;\n\n  x;\n</code></pre>',
    '<blockquote><p>quote</p><p>second</p></blockquote>',
    '<hr>',
    '<h2>heading</h2>',
  ];
  for (const [i, first] of complexCells.entries()) {
    for (const [j, second] of complexCells.entries()) {
      for (const kind of ['bare', 'header', 'wrapped']) {
        const table = '<table><tr><td>A ' + first + ' Z</td><td>' + second + '</td></tr></table>';
        const source = kind === 'wrapped' ? '<div class="joplin-table-wrapper">Leading ' + table + ' trailing</div>'
          : kind === 'header' ? table.replace('<table>', '<table><tr><th>One</th><th>Two</th></tr>')
            : table;
        samples[[kind, 'complex-table', i, j].join(':')] = '<p>before</p>' + source + '<p>after</p>';
      }
    }
  }
}
const result = Object.entries(samples).map(([name, source]) => {
  const value = { url: 'https://example.invalid/fixture', statusCode: 200, truncated: false,
    body: { kind: 'html', content: source } };
  const text = formatFetchOutput(value, cap);
  const start = text.indexOf('\n\n', text.indexOf('\n\n') + 2);
  const excluded = ['table_structural_hidden', 'table_html_hidden', 'details'].includes(name);
  const markdown = text.slice(start + 2);
  return { name, source, expected: excluded ? null : markdown, ...(excluded && { reference: markdown }),
    meta: fetchMetaFromValue(value, cap) };
});
await writeFile(report, JSON.stringify(result) + '\n');
