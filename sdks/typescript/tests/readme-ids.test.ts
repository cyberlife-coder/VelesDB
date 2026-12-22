/**
 * Every id the README's examples hand the SDK is one the SDK takes.
 *
 * The "Embedding helper" example gave its points `doc-0`, `doc-1`: the WASM
 * backend it runs on refuses them since every id is read by `parsePointId`.
 */

import { readFileSync } from 'node:fs';
import ts from 'typescript';
import { describe, it, expect } from 'vitest';
import { parsePointId } from '../src/backends/point-id';

const README = readFileSync(new URL('../README.md', import.meta.url), 'utf8');

/** The client methods whose second argument is an id, or a list of ids. */
const TAKES_AN_ID = new Set([
  'get', 'delete', 'bulkDelete', 'getNodeDegree', 'removeEdge', 'getNodeEdges', 'getNodePayload',
  'upsertNodePayload', 'unrelate', 'getRelations', 'setTtlDurable',
]);
const ID_KEYS = new Set(['id', 'startNode', 'cursor']);
const ENDPOINT_KEYS = new Set(['source', 'target']);

/** What a literal writes, each `${…}` standing for a counter; `undefined` when it is no literal. */
function written(node: ts.Expression): unknown {
  if (ts.isNumericLiteral(node)) { return Number(node.text); }
  if (ts.isStringLiteralLike(node)) { return node.text; }
  if (ts.isTemplateExpression(node)) {
    return node.head.text + node.templateSpans.map((span) => `0${span.literal.text}`).join('');
  }
  return undefined;
}

/** Whether `property` gives an id: `source` and `target` do in an edge, which has a label. */
function namesAnId(property: ts.PropertyAssignment): boolean {
  const key = property.name.getText();
  const beside = property.parent.properties.map((other) => other.name?.getText());
  return ID_KEYS.has(key) || (ENDPOINT_KEYS.has(key) && beside.includes('label'));
}

function idsAt(node: ts.Node): readonly ts.Expression[] {
  if (ts.isPropertyAssignment(node) && namesAnId(node)) { return [node.initializer]; }
  if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression)
    && TAKES_AN_ID.has(node.expression.name.text)) {
    return node.arguments.slice(1, 2).flatMap((given) => (ts.isArrayLiteralExpression(given) ? given.elements : [given]));
  }
  return [];
}

/** `[where, id]` for every id written in the TypeScript blocks of `markdown`. */
function exampleIds(markdown: string): Array<[string, unknown]> {
  const found: Array<[string, unknown]> = [];
  for (const block of markdown.matchAll(/^```typescript\n([\s\S]*?)^```/gm)) {
    const source = ts.createSourceFile('example.ts', block[1] ?? '', ts.ScriptTarget.Latest, true);
    const above = markdown.slice(0, block.index).split('\n').length;
    const visit = (node: ts.Node): void => {
      for (const id of idsAt(node)) {
        const line = above + 1 + source.getLineAndCharacterOfPosition(id.getStart()).line;
        if (written(id) !== undefined) { found.push([`README.md:${line} ${id.getText()}`, written(id)]); }
      }
      ts.forEachChild(node, visit);
    };
    visit(source);
  }
  return found;
}

describe('the ids of the README examples', () => {
  it.each(exampleIds(README))('%s is an id the SDK takes', (_where, id) => {
    expect(() => parsePointId(id)).not.toThrow();
  });

  it('are read wherever an example writes one', () => {
    const example = [
      '```typescript',
      "await db.upsertBatch('docs', rows.map((vector, i) => ({ id: `doc-${i}`, vector })));",
      "await db.addEdge('kg', { id: 1, source: 'a', target: 2, label: 'KNOWS' });",
      "await db.get('docs', 'b'); await db.bulkDelete('docs', [3, 'c']);",
      "await db.storeFact('docs', { id: 4, metadata: { source: 'not an id' } });",
      '```',
    ].join('\n');

    expect(exampleIds(example).map(([, id]) => id)).toEqual(['doc-0', 1, 'a', 2, 'b', 3, 'c', 4]);
  });
});
