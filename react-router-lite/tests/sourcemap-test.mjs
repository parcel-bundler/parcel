// Usage: node sourcemap-test.mjs <dist dir> <bundle name prefix> <string>...: finds each string in the
// bundle (`dist/client/todos-*.js`, say) and maps its position back, through the source map, to the
// original file, line and column, and the line there.
import {readFileSync, readdirSync} from 'node:fs';
import {join} from 'node:path';

const [dir, prefix, ...needles] = process.argv.slice(2);
const name = readdirSync(dir).find(f => f.startsWith(prefix + '-') && f.endsWith('.js'));
const code = readFileSync(join(dir, name), 'utf8');
const map = JSON.parse(readFileSync(join(dir, name + '.map'), 'utf8'));

const BASE64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
function decode(mappings) {
  const lines = [];
  let source = 0, line = 0, column = 0;
  for (const text of mappings.split(';')) {
    const segments = [];
    let generated = 0;
    for (const segment of text.split(',').filter(Boolean)) {
      const values = [];
      let value = 0, shift = 0;
      for (const char of segment) {
        const digit = BASE64.indexOf(char);
        value += (digit & 31) << shift;
        if (digit & 32) shift += 5;
        else {
          values.push(value & 1 ? -(value >> 1) : value >> 1);
          value = shift = 0;
        }
      }
      generated += values[0];
      if (values.length >= 4) {
        source += values[1], line += values[2], column += values[3];
        segments.push([generated, source, line, column]);
      }
    }
    lines.push(segments);
  }
  return lines;
}

const sections = (map.sections ?? [{offset: {line: 0, column: 0}, map}]).map(s => ({...s, lines: decode(s.map.mappings)}));
function original(line, column) {
  const section = sections.findLast(s => s.offset.line < line || (s.offset.line === line && s.offset.column <= column));
  const l = line - section.offset.line;
  const c = l === 0 ? column - section.offset.column : column;
  const segment = (section.lines[l] ?? []).findLast(s => s[0] <= c);
  if (!segment) return null;
  const [, source, oline, ocolumn] = segment;
  const text = section.map.sourcesContent?.[source]?.split('\n')[oline];
  return {source: section.map.sources[source], line: oline + 1, column: ocolumn, text: text?.trim()};
}

const results = {};
const lines = code.split('\n');
for (const needle of needles) {
  const line = lines.findIndex(l => l.includes(needle));
  results[needle] = line < 0 ? 'not in the bundle' : original(line, lines[line].indexOf(needle));
}
console.log(JSON.stringify({bundle: name, results}, null, 2));
