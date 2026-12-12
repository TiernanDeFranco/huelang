import { readFile, writeFile } from 'node:fs/promises';
import { createHueHighlighter, parsedColors, parseHue, theme } from './highlighter.mjs';

const [input, output, ...extra] = process.argv.slice(2);
if (!input || !output || extra.length > 0) {
  console.error('Usage: npm run highlight -- INPUT.hue OUTPUT.html');
  process.exit(1);
}

const source = (await readFile(input, 'utf8')).trimEnd();
const spans = await parseHue(source);
const highlighter = await createHueHighlighter();
try {
  const code = highlighter.codeToHtml(source, { lang: 'hue', theme, transformers: [parsedColors(spans, source)] });
  await writeFile(output, `<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Hue source</title>
<style>
  body { margin: 0; padding: 20px; background: #0d1117; color-scheme: dark; }
  pre { margin: 0; padding: 8px 12px; overflow-x: auto; font-size: 16px; line-height: 1.5; tab-size: 4; }
  code { font-family: Consolas, Menlo, monospace; }
</style>
${code}
</html>
`);
} finally {
  highlighter.dispose();
}
