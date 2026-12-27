// Drive the exact packaged-smoke fixture without a desktop or preview build.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = process.env.DAK_PREVIEW_TEST_ROOT;
const data = join(process.env.DAK_DATA, 'whats-rs-preview', 'state', 'accounts', '1', 'baileys');
const bridge = fileURLToPath(new URL('./bridge.mjs', import.meta.url));
const owner = '10000002@s.whatsapp.net';
const store = 'desktop-preview-fixture-v1';
const request = (id, method, params = {}) => ({ id, method, params });
const hello = (owner, store) => request(1, 'hello', { protocol: 1, accountProof: { owner, store } });
const connect = request(2, 'connect');
const presence = request(3, 'presence');
const ack = (id, seq) => request(id, 'ack', { seq });
const shutdown = request(7, 'shutdown');
const marker = (generation, name) => join(root, 'markers', `bridge-${generation}`, name);

function run(requests, exitCode) {
  const result = spawnSync(process.execPath, [bridge, data], {
    input: requests.map((entry) => `${JSON.stringify(entry)}\n`).join(''),
    encoding: 'utf8',
    timeout: 5000,
    windowsHide: true,
    env: { ...process.env, DAK_PREVIEW_TEST_NODE: process.execPath },
  });
  assert.ifError(result.error);
  assert.equal(result.status, exitCode, result.stderr);
  return result.stdout.trim().split('\n').filter(Boolean).map((line) => JSON.parse(line));
}

const initial = run([hello(null, null), connect, presence, ack(4, 1), ack(5, 2)], 1);
assert.deepEqual(initial[0].ok, { protocol: 1, store, lockedChats: [], account: null });
assert.deepEqual(initial.flatMap((frame) => frame.seq ?? []), [1, 2]);
assert.ok(initial.some((frame) => frame.state === 'open' && frame.user.id === owner));
assert.ok(existsSync(marker(1, 'ready')));
assert.ok(!existsSync(marker(1, 'shutdown')));

const restored = run([hello(owner, store), ack(4, 2), connect, presence, ack(5, 3), ack(6, 0), shutdown], 0);
assert.equal(restored[0].seq, 2);
assert.deepEqual(restored[1].ok.account, [owner]);
assert.deepEqual(restored.flatMap((frame) => frame.seq ?? []), [2, 3]);
assert.deepEqual(restored.at(-1), { id: shutdown.id, ok: null });
for (const name of ['ready', 'heartbeat', 'shutdown']) assert.ok(existsSync(marker(2, name)));

assert.deepEqual(run([hello(owner, 'different-store'), connect], 2), []);
assert.match(readFileSync(marker(3, 'error'), 'utf8'), /Account or store proof/);
assert.ok(!existsSync(marker(3, 'ready')));
console.log('Offline fixture passed: fresh and verified hello, replay, new message, heartbeat, shutdown, and wrong-store rejection.');
