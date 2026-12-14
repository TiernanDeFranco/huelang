import assert from 'node:assert/strict';
import { createHueHighlighter, parsedColors, parseHue, theme } from './highlighter.mjs';

const source = String.raw`//! Exported module
use vector::Vec2 as Point;
pub use math::Point;

#target[freestanding]
pkg const LIMIT: usize = 8;
pub fn advance(limit: usize) -> usize
    req: [limit <= LIMIT]
    ens: [items[0] == result]
{
    let mut i: usize = 0;
    while i < limit inv: [i <= limit] { i += 1; }
    #assert[i == limit];
    #assert_eq[i, limit];
    #assert[: { i == limit }];
    let unsafe = i;
    let result = i;
    i
}

trusted ffi @fn dispatch(worker: fn(u64) -> u64)
    effects: [Start(worker), Alloc, Acquire(close)];

#ensures[result == 0]
fn zero() -> i32 { 0 }

contract Bounded(i: usize) { i <= LIMIT }
macro preserve { ($value: expr) => { $value } }
fn staged() -> i32 { #preserve[7] }
let a = "pub \u{03bb}";
/* nested /* pub */ pkg */
trusted C(x) -> u32
    ens: [result <= 255]
{
    if (x) { return (uint32_t)x; }
    return 0;
}
pub fn after_c() {}
ffi export fn native_entry() {}
fn check(event: Event) -> bool { event is Event::Quit }
fn pi() -> f32 { 3.14159e0 }
impl<T> Event<T>::Quit { pub fn is_terminal(&self) -> bool { true } }
async fn animate(ticks: u64) -> i32
    inv: [ticks > 0]
    inv cancel: [ticks < 9]
{ await show(ticks) }
fn async() {}
fn staging(x: i32) -> i32 {
    #for i in 0..1 { #if i == 0 { #assert[true]; } }
    #if true { x } #else { #match true { true => x, _ => 0 } }
}
`;

const highlighter = await createHueHighlighter();
try {
  const result = highlighter.codeToTokens(source, { lang: 'hue', theme, includeExplanation: true });
  const lines = source.split('\n');

  function tokenAt(linePrefix, text) {
    const index = lines.findIndex(line => line.startsWith(linePrefix));
    assert.notEqual(index, -1, linePrefix);
    const column = lines[index].indexOf(text);
    assert.notEqual(column, -1, text);
    let offset = 0;
    for (const token of result.tokens[index]) {
      for (const part of token.explanation) {
        const end = offset + part.content.length;
        if (column >= offset && column + text.length <= end) {
          return { scopes: part.scopes.map(scope => scope.scopeName), color: token.color };
        }
        offset = end;
      }
    }
    assert.fail(`Missing token "${text}" on line ${index + 1}`);
  }

  const scopesAt = (line, text) => tokenAt(line, text).scopes;

  for (const [line, token, scope] of [
    ['//!', '//! Exported module', 'comment.line.documentation.hue'],
    ['use', 'as', 'keyword.control.import.hue'],
    ['pub use math::Point', 'use', 'keyword.control.import.hue'],
    ['#target', 'target', 'entity.name.type.directive.hue'],
    ['pkg', 'pkg', 'storage.modifier.visibility.hue'],
    ['pkg', 'LIMIT', 'variable.other.constant.hue'],
    ['pub fn advance', 'pub', 'storage.modifier.visibility.hue'],
    ['pub fn advance', 'advance', 'entity.name.function.hue'],
    ['    req', 'req', 'keyword.other.contract.hue'],
    ['    ens', 'ens', 'keyword.other.contract.hue'],
    ['    ens', 'result', 'variable.language.result.hue'],
    ['#ensures', 'result', 'variable.language.result.hue'],
    ['    effects', 'effects', 'keyword.other.hue'],
    ['    effects', 'Start', 'support.function.proof.hue'],
    ['    while', 'inv', 'keyword.other.contract.hue'],
    ['    #assert_eq', 'assert_eq', 'entity.name.type.directive.hue'],
    ['    #assert', 'assert', 'entity.name.type.directive.hue'],
    ['contract', 'Bounded', 'entity.name.function.hue'],
    ['macro', '$value', 'variable.parameter.macro.hue'],
    ['fn staged', 'preserve', 'support.constant.macro.hue'],
    ['let a', '\\u{03bb}', 'constant.character.escape.hue'],
    ['/*', ' pkg ', 'comment.block.hue'],
    ['trusted C', 'trusted', 'storage.modifier.hue'],
    ['    if (x)', 'return', 'meta.embedded.block.c'],
    ['    return 0', 'return', 'meta.embedded.block.c'],
    ['pub fn after_c', 'pub', 'storage.modifier.visibility.hue'],
    ['ffi export fn native_entry', 'export', 'storage.modifier.hue'],
    ['fn check', 'is', 'keyword.operator.variant.hue'],
    ['fn pi', '3.14159e0', 'constant.numeric.float.hue'],
    ['impl<T>', 'impl', 'storage.type.hue'],
    ['async fn animate', 'async', 'storage.modifier.hue'],
    ['    inv:', 'inv', 'keyword.other.contract.hue'],
    ['    inv cancel', 'cancel', 'keyword.other.hue'],
    ['{ await show', 'await', 'keyword.control.hue'],
    ['    #for i', 'for', 'entity.name.type.directive.hue'],
    ['    #if true', 'if', 'entity.name.type.directive.hue'],
    ['    #if true', 'else', 'entity.name.type.directive.hue'],
    ['    #if true', 'match', 'entity.name.type.directive.hue'],
  ]) {
    assert.ok(scopesAt(line, token).includes(scope), `${token} needs scope ${scope}`);
  }
  assert.ok(!scopesAt('    req', 'LIMIT').includes('variable.other.constant.hue'));
  assert.ok(!scopesAt('    let unsafe', 'unsafe').includes('storage.modifier.hue'));
  assert.ok(!scopesAt('    let result', 'result').includes('variable.language.result.hue'));
  assert.ok(!scopesAt('pub fn after_c', 'pub').includes('meta.embedded.block.c'));
  assert.ok(!scopesAt('fn async()', 'async').includes('storage.modifier.hue'));
  console.log('Hue grammar scopes verified');

  const parsedSource = [
    '// 🐕 UTF-16 offsets',
    'pkg const limit: usize = 8;',
    'struct LIMIT { req: usize }',
    '#ensures[result == self::limit]',
    'pub fn count(req: usize) -> usize',
    '    req: [req <= limit]',
    '    ens: [result == req]',
    '{',
    '    let limit = limit;',
    '    let result: LIMIT = LIMIT { req: limit };',
    '    result.req',
    '}',
    'fn broken() { let x = ; }',
    'pkg fn after() -> usize { limit }',
    'fn unsafe() -> i32 { let unsafe = 2; unsafe }',
    'enum Event { Quit, Damage(u32), Move { x: f32, y: f32 } }',
    'fn step(event: Event) -> u32 {',
    '    let is = 1;',
    '    let command: Event = Event::Damage(is);',
    '    if event is Event::Quit { return 0; }',
    '    match command {',
    '        Event::Damage(value) => value,',
    '        Event::Move { x, y: _ } => 0,',
    '        _ => 0,',
    '    }',
    '}',
    'struct Pair { value: i32 }',
    'fn destructure(pair: Pair) -> i32 {',
    '    let Pair { value: limit } = pair;',
    '    let (answer,) = (limit,);',
    '    answer',
    '}',
    'enum Generic<T> { Quit, Data(T), Move { x: f32 } }',
    'impl<T> Generic<T>::Quit { pub fn is_terminal(&self) -> bool { true } }',
    'impl<T> Generic<T>::Data { pub fn inner(self) -> T { self.0 } }',
    'impl<T> Generic<T>::Move { pub fn x(&self) -> f32 { self.x } }',
    'fn make() -> Generic<i32>::Data { Generic::Data(7) }',
    'fn missing() -> Option<i32>::None { Option::None }',
    'trusted ffi @fn start(worker: fn(u64) -> u64) -> ^mut () effects: [Start(worker), Alloc, Acquire(close)];',
    'fn Start() {}',
    'macro preserve { ($value: expr) => { $value } }',
    'fn staged() -> i32 { #assert[true]; #preserve[7] }',
    'async fn animate(ticks: u64) -> i32',
    '    inv: [ticks > 0]',
    '    inv cancel: [ticks < 9]',
    '{ await show(ticks) }',
    'fn names(async: u64, suspend: u64, cancel: u64) -> u64 { async }',
  ].join('\r\n');
  const spans = await parseHue(parsedSource);
  const kindAt = (line, word, occurrence = 0) => {
    const lineStart = parsedSource.indexOf(line);
    assert.notEqual(lineStart, -1, line);
    const matches = [...line.matchAll(new RegExp(`\\b${word}\\b`, 'g'))];
    const column = matches[occurrence].index;
    return spans.find(span => span.start === lineStart + column)?.kind;
  };
  for (const [line, word, occurrence, kind] of [
    ['pkg const limit', 'pkg', 0, 'modifier'],
    ['pkg const limit', 'limit', 0, 'constant'],
    ['struct LIMIT { req:', 'LIMIT', 0, 'type'],
    ['struct LIMIT { req:', 'req', 0, 'property'],
    ['#ensures[result == self::limit]', 'result', 0, 'result'],
    ['#ensures[result == self::limit]', 'limit', 0, 'constant'],
    ['pub fn count(req:', 'req', 0, 'parameter'],
    ['    req: [req <= limit]', 'req', 0, 'keyword'],
    ['    req: [req <= limit]', 'req', 1, 'variable'],
    ['    req: [req <= limit]', 'limit', 0, 'constant'],
    ['    ens: [result == req]', 'result', 0, 'result'],
    ['    let limit = limit;', 'limit', 0, 'variable'],
    ['    let limit = limit;', 'limit', 1, 'constant'],
    ['    let result: LIMIT = LIMIT { req: limit };', 'result', 0, 'variable'],
    ['    let result: LIMIT = LIMIT { req: limit };', 'LIMIT', 1, 'type'],
    ['    let result: LIMIT = LIMIT { req: limit };', 'limit', 0, 'variable'],
    ['    result.req', 'req', 0, 'property'],
    ['pkg fn after() -> usize { limit }', 'limit', 0, 'constant'],
    ['fn unsafe() -> i32 { let unsafe = 2; unsafe }', 'unsafe', 0, 'function'],
    ['fn unsafe() -> i32 { let unsafe = 2; unsafe }', 'unsafe', 1, 'variable'],
    ['fn unsafe() -> i32 { let unsafe = 2; unsafe }', 'unsafe', 2, 'variable'],
    ['enum Event {', 'Event', 0, 'type'],
    ['enum Event { Quit', 'Quit', 0, 'enumMember'],
    ['enum Event { Quit, Damage(u32), Move { x:', 'x', 0, 'property'],
    ['    let is = 1;', 'is', 0, 'variable'],
    ['    let command: Event = Event::Damage(is);', 'Damage', 0, 'enumMember'],
    ['    if event is Event::Quit {', 'is', 0, 'keyword'],
    ['    if event is Event::Quit {', 'Quit', 0, 'enumMember'],
    ['        Event::Damage(value) => value,', 'Damage', 0, 'enumMember'],
    ['        Event::Move { x, y: _ } => 0,', 'x', 0, 'property'],
    ['    let Pair { value: limit } = pair;', 'Pair', 0, 'type'],
    ['    let Pair { value: limit } = pair;', 'value', 0, 'property'],
    ['    let (answer,) = (limit,);', 'limit', 0, 'variable'],
    ['impl<T> Generic<T>::Quit {', 'Generic', 0, 'type'],
    ['impl<T> Generic<T>::Quit {', 'Quit', 0, 'type'],
    ['impl<T> Generic<T>::Quit { pub fn is_terminal', 'is_terminal', 0, 'method'],
    ['impl<T> Generic<T>::Data { pub fn inner(self)', 'inner', 0, 'method'],
    ['impl<T> Generic<T>::Move { pub fn x(&self) -> f32 { self.x', 'x', 1, 'property'],
    ['fn make() -> Generic<i32>::Data { Generic::Data', 'Data', 0, 'type'],
    ['fn make() -> Generic<i32>::Data { Generic::Data', 'Data', 1, 'enumMember'],
    ['fn missing() -> Option<i32>::None { Option::None', 'None', 0, 'type'],
    ['fn missing() -> Option<i32>::None { Option::None', 'None', 1, 'enumMember'],
    ['effects: [Start(worker), Alloc, Acquire(close)];', 'Start', 0, 'keyword'],
    ['effects: [Start(worker), Alloc, Acquire(close)];', 'Alloc', 0, 'keyword'],
    ['fn Start() {}', 'Start', 0, 'function'],
    ['async fn animate', 'async', 0, 'modifier'],
    ['    inv: [ticks > 0]', 'inv', 0, 'keyword'],
    ['    inv cancel: [ticks < 9]', 'cancel', 0, 'keyword'],
    ['{ await show(ticks) }', 'await', 0, 'keyword'],
    ['{ await show(ticks) }', 'show', 0, 'function'],
    ['fn names(async: u64, suspend: u64, cancel: u64) -> u64 { async }', 'async', 0, 'parameter'],
    ['fn names(async: u64, suspend: u64, cancel: u64) -> u64 { async }', 'async', 1, 'variable'],
  ]) {
    assert.equal(kindAt(line, word, occurrence), kind, `${word} in ${line}`);
  }
  const html = highlighter.codeToHtml(parsedSource, {
    lang: 'hue', theme, transformers: [parsedColors(spans, parsedSource)],
  });
  assert.match(html, /<span style="color:#79c0ff">limit<\/span>/i);
  assert.match(html, /<span style="color:#ffa657">LIMIT<\/span>/i);
  assert.match(html, /<span style="color:#79c0ff">result<\/span>/i);
  assert.match(html, /<span style="color:#e6edf3">result<\/span>/i);
  assert.match(html, /<span style="color:#d2a8ff">staged<\/span>/i);
  assert.match(html, /<span style="color:#79c0ff">preserve<\/span>/i);
  assert.match(html, /<span style="color:#ffa657">assert<\/span>/i);
  console.log('Compiler-backed Hue tokens and HTML colors verified');
} finally {
  highlighter.dispose();
}
