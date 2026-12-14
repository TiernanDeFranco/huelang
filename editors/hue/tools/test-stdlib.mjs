import assert from 'node:assert/strict';
import { readdir, readFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import { createHueHighlighter, parseHue, theme } from './highlighter.mjs';

// Validate real std source in both editor paths, not just handpicked syntax samples.
const root = fileURLToPath(new URL('../../../std/src/', import.meta.url));
const files = (await readdir(root, { recursive: true })).filter(file => file.endsWith('.hue'));
const highlighter = await createHueHighlighter();
const coverage = new Map();
try {
  for (const file of files) {
    const source = (await readFile(path.join(root, file), 'utf8')).replaceAll('\r\n', '\n');
    const semantic = new Map((await parseHue(source)).map(span => [span.start, span]));
    const rendered = highlighter.codeToTokens(source, { lang: 'hue', theme, includeExplanation: true });
    const scopes = new Map();
    for (const line of rendered.tokens) {
      for (const token of line) {
        let offset = token.offset;
        for (const part of token.explanation) {
          scopes.set(offset, part.scopes.map(scope => scope.scopeName));
          offset += part.content.length;
        }
      }
    }

    for (const match of source.matchAll(/^[ \t]*(?:(pub|pkg)\b|(?:trusted )?ffi (export)\b|(req|ens|inv|effects|cost|abi|symbol)(?=[ \t]*(?:cancel[ \t]*)?:))/gm)) {
      const [, visibility, ffiExport, clause] = match;
      const word = visibility ?? ffiExport ?? clause;
      const start = match.index + match[0].lastIndexOf(word);
      const context = file + ':' + source.slice(0, start).split('\n').length + ' (' + word + ')';
      const expectedKind = visibility || ffiExport ? 'modifier' : 'keyword';
      const expectedScope = visibility ? 'storage.modifier.visibility.hue'
        : ffiExport ? 'storage.modifier.hue'
        : ['req', 'ens', 'inv'].includes(clause) ? 'keyword.other.contract.hue' : 'keyword.other.hue';
      assert.equal(semantic.get(start)?.kind, expectedKind, 'Compiler: ' + context);
      assert.ok(scopes.get(start)?.includes(expectedScope), 'TextMate: ' + context);
      coverage.set(word, (coverage.get(word) ?? 0) + 1);
    }
  }
} finally {
  highlighter.dispose();
}

for (const word of ['pub', 'pkg', 'req', 'ens', 'effects']) {
  assert.ok(coverage.has(word), 'No standard-library coverage for ' + word);
}
const count = [...coverage.values()].reduce((sum, value) => sum + value, 0);
console.log('Verified ' + count + ' keyword occurrences across ' + files.length + ' Hue std files');

