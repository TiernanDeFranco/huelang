import { readFile } from 'node:fs/promises';
import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { createHighlighter } from 'shiki';
import compiler from '../compiler.cjs';

export const theme = 'github-dark-default';

export async function createHueHighlighter() {
  const grammarPath = new URL('../syntaxes/hue.tmLanguage.json', import.meta.url);
  const grammar = JSON.parse(await readFile(grammarPath, 'utf8'));
  return createHighlighter({
    langs: ['c', { ...grammar, embeddedLangs: ['c'] }],
    themes: [theme],
  });
}

export function parseHue(source) {
  const executable = process.platform === 'win32' ? 'hue.exe' : 'hue';
  const local = fileURLToPath(new URL(`../../../target/debug/${executable}`, import.meta.url));
  return compiler.highlight(process.env.HUE_COMPILER || (existsSync(local) ? local : executable), source);
}

const colors = {
  keyword: '#ff7b72',
  modifier: '#ff7b72',
  namespace: '#79c0ff',
  type: '#ffa657',
  function: '#d2a8ff',
  method: '#d2a8ff',
  hueMacro: '#79c0ff',
  hueDirective: '#ffa657',
  constant: '#79c0ff',
  result: '#79c0ff',
  enumMember: '#79c0ff',
  parameter: '#e6edf3',
  property: '#e6edf3',
  variable: '#e6edf3',
};

export function parsedColors(spans, source) {
  return {
    name: 'hue:parsed-colors',
    tokens(lines) {
      let index = 0;
      return lines.map(line => line.flatMap(token => {
        const limit = token.offset + token.content.length;
        let start = token.offset;
        const parts = [];
        while (start < limit) {
          while (spans[index]?.end <= start) index++;
          const span = spans[index];
          const colored = span && span.start <= start;
          const end = Math.min(limit, colored ? span.end : (span?.start ?? limit));
          parts.push({
            ...token,
            offset: start,
            content: token.content.slice(start - token.offset, end - token.offset),
            color: colored ? colors[compiler.presentationKind(source, span)] : token.color,
          });
          start = end;
        }
        return parts;
      }));
    },
  };
}
