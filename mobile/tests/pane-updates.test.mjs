import assert from 'node:assert/strict';
import { test } from 'node:test';
import { orderedPaneUpdates } from '../src/pane-updates.ts';

const tick = () => new Promise((resolve) => setImmediate(resolve));

function delayedTerminal() {
  const trace = [];
  let cols = 80;
  let complete;
  const queue = orderedPaneUpdates((bytes, parsed) => {
    assert.equal(complete, undefined, 'one write at a time');
    complete = () => {
      trace.push(`parse ${bytes[0]} at ${cols}`);
      complete = undefined;
      parsed();
    };
  });
  return {
    trace,
    queue,
    complete: () => complete(),
    resize: (n) => { cols = n; trace.push(`resize ${n}`); },
  };
}

test('desktop resize waits for old bytes to parse and precedes new bytes', async () => {
  const { trace, queue, complete, resize } = delayedTerminal();
  const current = () => true;
  const replay = () => {};
  queue.output(current, replay, Uint8Array.of(1));
  queue.output(current, replay, Uint8Array.of(2));
  queue.event(current, () => resize(106));
  queue.output(current, replay, Uint8Array.of(3));
  await tick();
  assert.deepEqual(trace, []);
  complete();
  await tick();
  assert.deepEqual(trace, ['parse 1 at 80']);
  complete();
  await tick();
  assert.deepEqual(trace, ['parse 1 at 80', 'parse 2 at 80', 'resize 106']);
  complete();
  await tick();
  assert.deepEqual(trace, ['parse 1 at 80', 'parse 2 at 80', 'resize 106', 'parse 3 at 106']);
});

test('replay after reconnect waits for the in-flight write and skips stale updates', async () => {
  const { trace, queue, complete, resize } = delayedTerminal();
  let generation = 0;
  const old = () => generation === 0;
  queue.output(old, () => {}, Uint8Array.of(1));
  queue.event(old, () => resize(50));
  queue.output(old, () => {}, Uint8Array.of(2));
  await tick();
  generation++;
  queue.output(() => generation === 1, () => trace.push('replay reset'), Uint8Array.of(3));
  await tick();
  assert.deepEqual(trace, []);
  complete();
  await tick();
  assert.deepEqual(trace, ['parse 1 at 80', 'replay reset']);
  complete();
  await tick();
  assert.deepEqual(trace, ['parse 1 at 80', 'replay reset', 'parse 3 at 80']);
});
