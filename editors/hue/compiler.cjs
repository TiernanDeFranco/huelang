const { execFile } = require('node:child_process');

function highlight(compiler, source, signal) {
  return new Promise((resolve, reject) => {
    const child = execFile(compiler, ['highlight', '-'], {
      encoding: 'utf8',
      maxBuffer: 16 * 1024 * 1024,
      timeout: 10000,
      windowsHide: true,
      signal,
    }, (error, stdout) => {
      if (error) {
        reject(error);
        return;
      }
      try {
        resolve(JSON.parse(stdout));
      } catch (error) {
        reject(error);
      }
    });
    // The compiler may exit before reading stdin if it lacks the highlight command.
    child.stdin.on('error', reject);
    child.stdin.end(source, 'utf8');
  });
}

// The parser distinguishes macros from ordinary functions. A keyword
// immediately after # is a directive, not the ordinary keyword spelling.
function presentationKind(source, { start, kind }) {
  if (kind === 'macro') return 'hueMacro';
  if (kind === 'directive') return 'hueDirective';
  if (kind !== 'keyword') return kind;
  let before = start - 1;
  while (before >= 0 && /\s/.test(source[before])) before--;
  return source[before] === '#' ? 'hueDirective' : kind;
}

module.exports = { highlight, presentationKind };
