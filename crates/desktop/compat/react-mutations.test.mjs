import test from 'node:test';
import assert from 'node:assert/strict';
import { createMutationObservers } from './react-mutations.mjs';

test('row observers batch subtree mutations, filter attributes and drop stale deliveries', async () => {
  const view = { elements: new Map() };
  const row = { view, id: 1 };
  const child = { view, id: 2 };
  view.elements.set(2, child);
  const { MutationObserver, mutation, resetObservers } = createMutationObservers(() => view,
    (_, id) => id === 2 ? [2, 1] : [id]);
  const changes = [];
  const observer = new MutationObserver(records => changes.push(records.map(record => record.type)));
  observer.observe(row, { subtree: true, attributes: true, attributeFilter: ['hidden'], childList: true, characterData: true });
  mutation(view, 2, 'attributes', 'data-model-compact');
  mutation(view, 2, 'characterData');
  mutation(view, 3, 'attributes', 'hidden');
  mutation(view, 2, 'attributes', 'hidden');
  await Promise.resolve();
  mutation(view, 1, 'childList');
  resetObservers();
  await Promise.resolve();
  assert.deepEqual(changes, [['characterData', 'attributes']]);
});
