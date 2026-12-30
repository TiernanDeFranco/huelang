import { readFile, writeFile } from 'node:fs/promises';

const referencePath = new URL('../../../docs/KEYWORDS.md', import.meta.url);
const grammarPath = new URL('../syntaxes/hue.tmLanguage.json', import.meta.url);
const reference = await readFile(referencePath, 'utf8');
const source = await readFile(grammarPath, 'utf8');
const grammar = JSON.parse(source);

function wordsIn(heading) {
  const section = reference.split(/^## /m).find(section => section.startsWith(`${heading}\n`) || section.startsWith(`${heading}\r\n`));
  const words = [...(section ?? '').matchAll(/^\| `([A-Za-z_][A-Za-z_0-9]*)` \|/gm)].map(match => match[1]);
  if (words.length === 0) {
    throw new Error(`Missing keyword table in docs/KEYWORDS.md under "${heading}"`);
  }
  return words;
}

const wordPattern = words => `\\b(?:${words.join('|')})\\b`;
const wordGroup = heading => wordPattern(wordsIn(heading));

grammar.repository.keywords.patterns = [
  { name: 'support.module.hue', match: `${wordGroup('Path roots')}(?=\\s*::)` },
  { name: 'storage.modifier.visibility.hue', match: wordGroup('Visibility') },
  { name: 'keyword.control.import.hue', match: wordGroup('Imports') },
  { name: 'keyword.other.contract.hue', match: `${wordGroup('Clauses')}(?=\\s*(?::(?!:)|cancel\\s*:))` },
  { name: 'keyword.other.hue', match: `${wordGroup('Compiler and foreign metadata')}(?=\\s*:(?!:))` },
  { name: 'keyword.other.hue', match: `(?<=\\binv )${wordGroup('Invariant checkpoints')}(?=\\s*:)` },
  { name: 'keyword.control.hue', match: wordGroup('Control flow') },
  { name: 'storage.modifier.hue', match: wordPattern(wordsIn('Modifiers').filter(word => word !== 'async' && word !== 'export')) },
  { name: 'storage.modifier.hue', match: `${wordPattern(['async'])}(?=\\s+(?:@\\s*)?fn\\b)` },
  { match: '\\b(ffi)\\s+(\\b(?:export)\\b)', captures: { 1: { name: 'storage.type.hue' }, 2: { name: 'storage.modifier.hue' } } },
  { name: 'storage.type.hue', match: wordGroup('Declarations') },
  { name: 'keyword.other.hue', match: wordPattern(wordsIn('Proof words').filter(word => word !== 'is')) },
  { name: 'keyword.operator.variant.hue', match: `${wordPattern(['is'])}(?=\\s+[A-Za-z_][A-Za-z_0-9]*\\s*::)` },
  { name: 'support.type.foreign.hue', match: wordGroup('ABI names') },
];
grammar.repository.literals.patterns.find(rule => rule.name === 'constant.language.hue').match = wordGroup('Literal words');
grammar.repository.names.patterns.find(rule => rule.name === 'support.function.proof.hue').match =
  `${wordGroup('Proof functions and foreign effects')}(?=\\s*\\()`;

// These stage operators are not bracket directives.
const stagedControl = {
  match: '(#)\\s*(if|else|for|match)\\b',
  captures: {
    1: { name: 'punctuation.definition.annotation.hue' },
    2: { name: 'entity.name.type.directive.hue' },
  },
};
const directives = wordPattern([...wordsIn('Compiler directives'), 'assert', 'assert_eq', 'assert_ne', 'assert_fail', 'requires', 'ensures', 'invariant']);
grammar.repository.directives.patterns[0].match = `(\\[)\\s*(#)\\s*(${directives})(?=\\s*:)`;

grammar.repository.directives.patterns[1].match = `(#)\\s*(${directives})\\s*(\\[)`;
const bracketAttribute = {
  match: '(#)\\s*(\\[)\\s*([A-Za-z_]\\w*(?:::[A-Za-z_]\\w*)*)',
  captures: {
    1: { name: 'punctuation.definition.annotation.hue' },
    2: { name: 'punctuation.section.brackets.begin.hue' },
    3: { name: 'entity.name.type.directive.hue' },
  },
};
const bracketRule = grammar.repository.directives.patterns.findIndex(rule => rule.match === bracketAttribute.match);
if (bracketRule < 0) grammar.repository.directives.patterns.push(bracketAttribute);
else grammar.repository.directives.patterns[bracketRule] = bracketAttribute;
const controlRule = grammar.repository.directives.patterns.findIndex(rule => rule.match === stagedControl.match || rule.match === stagedControl.match.replace("|match", ""));
if (controlRule < 0) grammar.repository.directives.patterns.push(stagedControl);
else grammar.repository.directives.patterns[controlRule] = stagedControl;

const generated = `${JSON.stringify(grammar, null, 2)}\n`;
if (process.argv.includes('--check')) {
  if (source.replaceAll('\r\n', '\n') !== generated) {
    throw new Error('Hue grammar keyword rules differ from docs/KEYWORDS.md. Run npm run sync.');
  }
} else {
  await writeFile(grammarPath, generated);
}
