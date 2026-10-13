// Uses the installed Pi package's extension loader dependencies. No network,
// user configuration, credentials, tools or system clipboard are accessed.
import assert from 'node:assert/strict';
import { resolve, join } from 'node:path';
import { pathToFileURL } from 'node:url';
const packageDirectory = resolve(process.argv[2]);
const { createJiti } = await import(pathToFileURL(join(packageDirectory, 'node_modules/jiti/lib/jiti.mjs')).href);
const jiti = createJiti(import.meta.url, { alias: {
  '@earendil-works/pi-ai': join(packageDirectory, 'node_modules/@earendil-works/pi-ai/dist/index.js'),
} });
const { streamFixture } = await jiti.import(resolve('scripts/perf/pi-offline-fixture.ts'));
const model = { api: 'fixture-api', provider: 'fixture-provider', id: 'fixture-model' };
const collect = async (options, observer = () => {}) => {
  const events = [];
  for await (const event of streamFixture(model, { messages: [] }, options)) {
    events.push(event);
    observer(event);
  }
  return events;
};
const short = { onPayload: () => ({ rows: 8 }) };
const normal = await collect(short);
assert.deepEqual(normal.map(e => e.type), ['start', 'text_start', 'text_delta', 'text_end', 'done']);
assert.equal(normal.at(-1).message.usage.output, [...normal.at(-1).message.content[0].text].length);
assert.equal(normal.at(-1).reason, 'stop');
const cancelledBeforeStart = new AbortController();
cancelledBeforeStart.abort();
const before = await collect({ ...short, signal: cancelledBeforeStart.signal });
assert.deepEqual(before.map(e => e.type), ['error']);
assert.equal(before[0].reason, 'aborted');
const hookCancel = new AbortController();
const hook = await collect({ ...short, signal: hookCancel.signal,
  onProviderStreamEvent: async () => { hookCancel.abort(); } });
assert.equal(hook.at(-1).reason, 'aborted');
assert.ok(!hook.some(e => e.type === 'done' || e.type === 'text_end' || e.type === 'text_delta'));
const delayCancel = new AbortController();
const delay = await collect({ ...short, signal: delayCancel.signal }, event => {
  if (event.type === 'text_delta') delayCancel.abort();
});
assert.equal(delay.at(-1).reason, 'aborted');
assert.ok(!delay.some(e => e.type === 'done' || e.type === 'text_end'));
assert.equal(delay.filter(e => e.type === 'error').length, 1);
console.log('4 offline provider cases passed: normal, pre-start abort, last hook abort, last delay abort. Not TUI/performance acceptance.');
