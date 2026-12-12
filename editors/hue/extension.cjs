const { existsSync } = require('node:fs');
const path = require('node:path');
const vscode = require('vscode');
const { highlight, presentationKind } = require('./compiler.cjs');

const legend = new vscode.SemanticTokensLegend(
  ['keyword', 'modifier', 'namespace', 'type', 'function', 'method', 'macro',
    'variable', 'parameter', 'property', 'enumMember', 'hueResult', 'hueDirective', 'hueMacro'],
  ['readonly'],
);

function activate(context) {
  const fileName = process.platform === 'win32' ? 'hue.exe' : 'hue';
  const bundled = path.join(context.extensionPath, 'bin', fileName);
  context.subscriptions.push(vscode.languages.registerDocumentSemanticTokensProvider(
    { language: 'hue' },
    {
      async provideDocumentSemanticTokens(document, cancellation) {
        if (!vscode.workspace.isTrusted || cancellation.isCancellationRequested) return;
        const version = document.version;
        const compiler = vscode.workspace.getConfiguration('hue', document.uri).get('compilerPath')
          || (existsSync(bundled) ? bundled : fileName);
        const abort = new AbortController();
        const subscription = cancellation.onCancellationRequested(() => abort.abort());
        try {
          const source = document.getText();
          const tokens = await highlight(compiler, source, abort.signal);
          if (cancellation.isCancellationRequested || document.version !== version) return;

          const builder = new vscode.SemanticTokensBuilder(legend);
          for (const { start, end, kind } of tokens) {
            const type = kind === 'constant' ? 'variable' : kind === 'result' ? 'hueResult'
              : presentationKind(source, { start, kind });
            const modifiers = kind === 'constant' ? ['readonly'] : [];
            builder.push(new vscode.Range(document.positionAt(start), document.positionAt(end)), type, modifiers);
          }
          return builder.build();
        } catch {
          // Keep TextMate highlighting available when the compiler cannot be launched.
          return undefined;
        } finally {
          subscription.dispose();
        }
      },
    },
    legend,
  ));
}

module.exports = { activate };
