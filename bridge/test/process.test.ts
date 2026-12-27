import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { useSqliteAuthState } from 'baileys';
import { Store } from '../src/store.ts';
import { start } from './harness.ts';

test('handshake, errors and clean exit', async () => {
  const b = start();
  const hello = await b.call('hello', { protocol: 1 });
  assert.equal(hello.protocol, 1);
  assert.equal(Object.hasOwn(hello, 'account'), false);
  assert.match(hello.baileys, /^\d+\.\d+\.\d+/);
  await assert.rejects(b.call('nope'), /unknown method/);
  await assert.rejects(b.call('send', { chat: 'x', id: '1', text: 'x' }), /offline/);
  const target = { chat: '101@s.whatsapp.net', id: 'M1' };
  await assert.rejects(b.call('fetchHistory', target), /history anchor not found/);
  await assert.rejects(b.call('sendPoll', { ...target, question: 'When?', options: ['Now', 'Later'], selectableCount: 1 }), /offline/);
  await assert.rejects(b.call('votePoll', { ...target, selected: [0] }), /poll not found/);
  await assert.rejects(b.call('pollResults', target), /poll not found/);
  await assert.rejects(b.call('sendLocation', { ...target, latitude: 0, longitude: 0 }), /offline/);
  b.child.stdin.write('not json\n');
  assert.equal((await b.call('ack', { seq: 0 })), null);
  await b.call('shutdown');
  assert.equal(await b.exited, 0);
});

test('an app that disappears takes the bridge with it', async () => {
  const b = start();
  await b.call('hello', { protocol: 1 });
  b.child.stdin.end();
  assert.equal(await b.exited, 0);
});

test('a mismatched app is refused', async () => {
  const b = start();
  await assert.rejects(b.call('hello', { protocol: 999 }), /protocol 1 required/);
  await b.clean();
});

test('preview hello only replays after matching the local account and outbox', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'dak-proof-'));
  try {
    const owner = '10000001@s.whatsapp.net';
    const store = new Store(join(dir, 'bridge.db'));
    const storeId = store.id;
    store.push({ event: 'delete', chat: owner, id: 'fixture-message' });
    store.close();
    const auth = await useSqliteAuthState({ dbPath: join(dir, 'session.db'), driver: 'node:sqlite' });
    auth.state.creds.me = { id: '10000001:3@s.whatsapp.net', name: 'Synthetic' };
    await auth.saveCreds();
    auth.close();

    for (const proof of [
      { owner: '10000002@s.whatsapp.net', store: storeId },
      { owner, store: 'wrong-store' },
      { owner: null, store: null },
    ]) {
      const b = start(dir);
      try {
        await assert.rejects(b.call('hello', { protocol: 1, accountProof: proof }), /verify the owner/);
        await assert.rejects(b.call('ack', { seq: 1 }), /not been verified/);
        await assert.rejects(b.call('connect'), /not been verified/);
        await assert.rejects(b.call('hello', { protocol: 1 }), /already been requested/);
        assert.deepEqual(b.events, []);
      } finally {
        b.child.stdin.end();
        await b.exited;
      }
    }
    const b = start(dir);
    try {
      const hello = await b.call('hello', { protocol: 1, accountProof: { owner, store: storeId } });
      assert.deepEqual(hello.account, [owner]);
      await b.until(event => event.seq === 1, 10_000);
      assert.equal(b.events[0].seq, 1);
    } finally {
      b.child.stdin.end();
      await b.exited;
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('preview hello explicitly reports an empty unpaired profile', async () => {
  const b = start();
  try {
    const hello = await b.call('hello', { protocol: 1, accountProof: { owner: null, store: null } });
    assert.equal(hello.account, null);
    assert.equal(await b.call('ack', { seq: 0 }), null);
    assert.deepEqual(b.events, []);
  } finally {
    await b.clean();
  }
});
