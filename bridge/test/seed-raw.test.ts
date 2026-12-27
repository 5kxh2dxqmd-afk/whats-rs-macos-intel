import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { useSqliteAuthState } from 'baileys';
import type { WASocket } from 'baileys';
import { MAX_RAW_BATCH_BYTES, MAX_RAW_BATCH_ROWS, MAX_RAW_BODY_BYTES } from '../src/protocol.ts';
import { Store } from '../src/store.ts';
import { WhatsApp } from '../src/wa.ts';
import { start } from './harness.ts';

const ACCOUNT = '15550000000@s.whatsapp.net';
const OTHER = '15550000009@s.whatsapp.net';
const CHAT = '15550000001@s.whatsapp.net';
const BASE64 = (bytes: Uint8Array | readonly number[]) => Buffer.from(bytes).toString('base64');

function fakeSocket(account = ACCOUNT) {
  return {
    ev: new EventEmitter(),
    ws: new EventEmitter(),
    user: { id: account, name: 'Fixture', username: 'fixture' },
    getStatus: () => 'open',
    fetchBlocklist: async () => [],
    groupFetchAllParticipating: async () => ({}),
    authState: { keys: { set: async () => {}, get: async () => ({}) } },
    resyncAppState: async () => {},
    destroy: async () => {},
  };
}

async function fixture() {
  const dir = mkdtempSync(join(tmpdir(), 'dak-seed-'));
  const store = new Store(join(dir, 'bridge.db'));
  const auth = await useSqliteAuthState({ dbPath: join(dir, 'session.db'), driver: 'node:sqlite' });
  auth.state.creds.me = { id: ACCOUNT, name: 'Synthetic' };
  await auth.saveCreds();
  auth.close();
  const events: any[] = [];
  const wa = new WhatsApp(dir, store, event => events.push(event), () => {});
  const sock = fakeSocket();
  wa.attach(sock as unknown as WASocket, async () => {});
  assert.deepEqual(await wa.accountProof(), [ACCOUNT]);
  wa.setFavoriteOwner(ACCOUNT, store.id);
  return {
    dir, store, wa, sock, events,
    cleanup: async () => { await wa.close(); store.close(); rmSync(dir, { recursive: true, force: true }); },
  };
}

test('store.seedRaw inserts only missing raw rows in one transaction and leaves other state alone', () => {
  const store = new Store(':memory:');
  try {
    store.putRaw(CHAT, 'existing', 100, Buffer.from('old body'));
    store.push({ event: 'delete', chat: CHAT, id: 'fixture' });
    const pendingBefore = store.pending(0);
    const result = store.seedRaw([
      { chat: CHAT, id: 'existing', ts: 999, body: Buffer.from('replacement') },
      { chat: CHAT, id: 'fresh', ts: 200, body: Buffer.from('new body') },
      { chat: CHAT, id: 'fresh', ts: 201, body: Buffer.from('duplicate in batch') },
    ]);
    assert.deepEqual(result, { inserted: 1, skipped: 2 });
    assert.equal(Buffer.from(store.getRaw(CHAT, 'existing')!).toString(), 'old body');
    assert.equal(Buffer.from(store.getRaw(CHAT, 'fresh')!).toString(), 'new body');
    assert.deepEqual(store.rawAfter('', '', 10).map(row => [row.id, row.ts]), [
      ['existing', 100], ['fresh', 200],
    ]);
    assert.deepEqual(store.pending(0), pendingBefore);
    assert.equal(store.seedRaw([]).inserted, 0);
  } finally {
    store.close();
  }
});

test('seedRaw requires the current socket account and the verified owner and store proof', async () => {
  const f = await fixture();
  try {
    const row = { chat: CHAT, id: 'M1', ts: 123, body: BASE64(Buffer.from('raw')) };
    assert.deepEqual(await f.wa.seedRaw({ account: ACCOUNT, store: f.store.id, rows: [row] }), { inserted: 1, skipped: 0 });
    assert.deepEqual(await f.wa.seedRaw({ account: ACCOUNT, store: f.store.id, rows: [row] }), { inserted: 0, skipped: 1 });
    await assert.rejects(f.wa.seedRaw({ account: ACCOUNT, store: 'other-store', rows: [row] }), /verify the import account/);
    await assert.rejects(f.wa.seedRaw({ account: OTHER, store: f.store.id, rows: [row] }), /verify the import account/);
    // A replacement socket or closed socket cannot authorize writes.
    const replacement = fakeSocket(OTHER);
    f.wa.attach(replacement as unknown as WASocket, async () => {});
    await assert.rejects(f.wa.seedRaw({ account: ACCOUNT, store: f.store.id, rows: [row] }), /verify the import account/);
    replacement.getStatus = () => 'closed';
    await assert.rejects(f.wa.seedRaw({ account: ACCOUNT, store: f.store.id, rows: [row] }), /offline/);
    // Without the hello proof even a matching local session is refused.
    const dir = mkdtempSync(join(tmpdir(), 'dak-seed-proof-'));
    const store = new Store(join(dir, 'bridge.db'));
    const auth = await useSqliteAuthState({ dbPath: join(dir, 'session.db'), driver: 'node:sqlite' });
    auth.state.creds.me = { id: ACCOUNT, name: 'Synthetic' };
    await auth.saveCreds();
    auth.close();
    const wa = new WhatsApp(dir, store, () => {}, () => {});
    try {
      wa.attach(fakeSocket() as unknown as WASocket, async () => {});
      await wa.accountProof();
      await assert.rejects(wa.seedRaw({ account: ACCOUNT, store: store.id, rows: [row] }), /verify the import account/);
    } finally {
      await wa.close();
      store.close();
      rmSync(dir, { recursive: true, force: true });
    }
  } finally {
    await f.cleanup();
  }
});

test('seedRaw validates direct JIDs, ids, timestamps, base64 bodies and batch bounds', async () => {
  const f = await fixture();
  try {
    const valid = { chat: CHAT, id: 'M1', ts: 123, body: BASE64(Buffer.from('raw')) };
    const send = (rows: any[]) => f.wa.seedRaw({ account: ACCOUNT, store: f.store.id, rows });
    const before = f.store.rawAfter('', '', 10).length;
    for (const row of [
      { ...valid, chat: '12345@lid' },
      { ...valid, chat: '120363000000000001@g.us' },
      { ...valid, chat: 'not-a-jid' },
      { ...valid, chat: '12345678@s.whatsapp.net.extra' },
      { ...valid, id: '' },
      { ...valid, id: 'x'.repeat(513) },
      { ...valid, ts: 0 },
      { ...valid, ts: -1 },
      { ...valid, ts: 1.5 },
      { ...valid, ts: '123' },
      { ...valid, body: '' },
      { ...valid, body: 'not base64!' },
      { ...valid, body: BASE64(Buffer.alloc(MAX_RAW_BODY_BYTES + 1)) },
    ]) {
      await assert.rejects(send([valid, row]), /Invalid raw seed|Raw seed batch/);
    }
    await assert.rejects(send(Array.from({ length: MAX_RAW_BATCH_ROWS + 1 }, (_, index) => ({
      ...valid, id: `M${index}`, body: BASE64(Buffer.from('x')),
    }))), /Invalid raw seed batch/);
    const big = 200 * 1024;
    await assert.rejects(send(Array.from({ length: Math.floor(MAX_RAW_BATCH_BYTES / big) + 1 }, (_, index) => ({
      ...valid, id: `B${index}`, body: BASE64(Buffer.alloc(big, index)),
    }))), /too large/);
    assert.equal(f.store.rawAfter('', '', 10).length, before, 'invalid batches insert nothing');
    assert.deepEqual(await send([{ ...valid, body: BASE64(Buffer.alloc(MAX_RAW_BODY_BYTES, 7)) }]), {
      inserted: 1, skipped: 0,
    });
    assert.deepEqual(f.events, [], 'seeding never emits events or notifications');
  } finally {
    await f.cleanup();
  }
});

test('the preview RPC refuses raw seeding without an account proof', async () => {
  const b = start();
  try {
    await b.call('hello', { protocol: 1 });
    const body = BASE64(Buffer.from('synthetic raw'));
    await assert.rejects(b.call('seedRaw', {
      account: ACCOUNT, store: 'store', rows: [{ chat: CHAT, id: 'M1', ts: 123, body }],
    }), /verify the import account/);
  } finally {
    await b.clean();
  }
});
