import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setImmediate } from 'node:timers/promises';
import { test } from 'node:test';
import type { WASocket } from 'baileys';
import { Store } from '../src/store.ts';
import { WhatsApp } from '../src/wa.ts';

const ME = '919800000001@s.whatsapp.net';
const PEER = '919800000002@s.whatsapp.net';
const OTHER = '919800000003@s.whatsapp.net';
const LID = '1234567@lid';
const request = { chat: PEER, id: 'wire-1', clientId: 'client-1', text: 'synthetic text' };

class Socket extends EventEmitter {
  ev = this;
  ws = new EventEmitter();
  sent: { chat: string; id: string }[] = [];
  connected = true;
  user: { id: string };

  constructor(account: string) {
    super();
    this.user = { id: account };
  }

  getStatus() { return this.connected ? 'open' : 'close'; }
  async destroy() {}
  async sendMessage(chat: string, _content: unknown, { messageId: id }: { messageId: string }) {
    this.sent.push({ chat, id });
    return { key: { remoteJid: chat, id, fromMe: true }, messageTimestamp: 123 };
  }
  ack(chat = PEER, id = request.id, error?: string) {
    this.ws.emit('CB:ack,class:message', { attrs: { class: 'message', from: chat, id, error } });
  }
}

function fixture() {
  const dir = mkdtempSync(join(tmpdir(), 'dak-send-recovery-'));
  const path = join(dir, 'bridge.db');
  const instances: { wa: WhatsApp; store: Store }[] = [];
  return {
    dir,
    open(account = ME) {
      const store = new Store(path);
      const wa = new WhatsApp(dir, store, () => {}, () => {});
      const sock = new Socket(account);
      wa.attach(sock as unknown as WASocket, async () => {});
      instances.push({ wa, store });
      return { store, wa, sock };
    },
    async clean() {
      for (const { wa, store } of instances) {
        await wa.close();
        store.close();
      }
      rmSync(dir, { recursive: true, force: true });
    },
  };
}

test('client send coalesces duplicates and replays the confirmation without crossing chats or accounts', async t => {
  const f = fixture();
  t.after(() => f.clean());
  const { wa, sock, store } = f.open();
  const first = wa.send(request);
  const duplicate = wa.send(request);
  await assert.rejects(wa.send({ ...request, text: 'changed' }), /different content/);
  await setImmediate();
  assert.equal(sock.sent.length, 1);
  assert.equal(store.sendAttempt(ME, PEER, request.clientId)?.state, 'pending');
  sock.ack(OTHER);
  assert.equal(store.sendAttempt(ME, PEER, request.clientId)?.state, 'pending');
  sock.ack();
  assert.deepEqual(await Promise.all([first, duplicate]), [{ ts: 123 }, { ts: 123 }]);

  const { wa: reopened, sock: next } = f.open();
  next.connected = false;
  assert.deepEqual(await reopened.send(request), { ts: 123 });
  assert.equal(next.sent.length, 0);
  await assert.rejects(reopened.send({ ...request, text: 'changed' }), /different content/);
  next.connected = true;
  const elsewhere = reopened.send({ ...request, chat: OTHER });
  await setImmediate();
  next.ack(OTHER);
  assert.deepEqual(await elsewhere, { ts: 123 });

  const { wa: separate, sock: separateSocket } = f.open(OTHER);
  const separateSend = separate.send({ ...request, text: 'other account' });
  await setImmediate();
  separateSocket.ack();
  assert.deepEqual(await separateSend, { ts: 123 });
  assert.deepEqual(separateSocket.sent, [{ chat: PEER, id: request.id }]);
});

test('interruptions are never retransmitted and only scoped positive delivery evidence recovers them', async t => {
  const f = fixture();
  t.after(() => f.clean());
  const { wa, sock } = f.open();
  const interrupted = wa.send({ ...request, chat: LID });
  const failed = assert.rejects(interrupted, /delivery is uncertain/);
  await setImmediate();
  sock.connected = false;
  sock.emit('connection.update', { connection: 'close' });
  await failed;
  await wa.close();

  const { wa: reopened, sock: next, store } = f.open();
  next.emit('lid-mapping.update', { lid: LID, pn: PEER });
  const localEcho = {
    key: { remoteJid: PEER, id: request.id, fromMe: true },
    message: { conversation: request.text }, messageTimestamp: 123, status: 1,
  };
  next.emit('messages.upsert', { messages: [localEcho], type: 'append' });
  assert.equal(store.sendAttempt(ME, PEER, request.clientId)?.state, 'pending');
  next.emit('messages.update', [{ key: { ...localEcho.key, fromMe: false }, update: { status: 2 } }]);
  await assert.rejects(reopened.send(request), /delivery is uncertain/);
  next.emit('messages.update', [{ key: { ...localEcho.key, remoteJid: OTHER }, update: { status: 2 } }]);
  await assert.rejects(reopened.send(request), /delivery is uncertain/);
  next.emit('messages.update', [{ key: localEcho.key, update: { status: 2 } }]);
  assert.deepEqual(await reopened.send(request), { ts: 123 });
  assert.deepEqual(next.sent, []);
});

test('file replay does not read a removed source and a missing source before submission is safe to retry', async t => {
  const f = fixture();
  t.after(() => f.clean());
  const { wa, sock, store } = f.open();
  const path = join(f.dir, 'synthetic.txt');
  const file = { chat: PEER, id: 'file-1', clientId: 'client-file-1', path, caption: 'synthetic caption' };
  await assert.rejects(wa.sendFile(file), /media file not found/);
  assert.equal(store.sendAttempt(ME, PEER, file.clientId), undefined);
  writeFileSync(path, 'synthetic file');
  const wrote = new Promise<void>(resolve => {
    const send = sock.sendMessage.bind(sock);
    sock.sendMessage = async (...args) => {
      const result = await send(...args);
      resolve();
      return result;
    };
  });
  const submitted = wa.sendFile(file);
  await wrote;
  sock.ack(PEER, file.id);
  assert.deepEqual(await submitted, { ts: 123 });
  rmSync(path);

  const { wa: reopened, sock: next, store: reopenedStore } = f.open();
  assert.deepEqual(await reopened.sendFile(file), { ts: 123 });
  await assert.rejects(reopened.sendFile({ ...file, caption: 'different' }), /different content/);
  assert.deepEqual(next.sent, []);
  reopenedStore.dropRaw(PEER);
  assert.deepEqual(await reopened.sendFile(file), { ts: 123 });
  reopenedStore.wipe();
  assert.equal(reopenedStore.sendAttempt(ME, PEER, file.clientId), undefined);
});

test('refusals are durable, while requests without client IDs keep their legacy semantics', async t => {
  const f = fixture();
  t.after(() => f.clean());
  const { wa, sock } = f.open();
  const refused = assert.rejects(wa.send(request), /refused.*463/);
  await setImmediate();
  sock.ack(PEER, request.id, '463');
  await refused;
  await assert.rejects(wa.send(request), /refused.*463/);
  const legacy = { ...request, clientId: undefined, id: 'legacy' };
  for (let i = 0; i < 2; i++) {
    const send = wa.send(legacy);
    await setImmediate();
    sock.ack(PEER, legacy.id);
    assert.deepEqual(await send, { ts: 123 });
  }
  assert.deepEqual(sock.sent.map(m => m.id), [request.id, legacy.id, legacy.id]);
});

test('a failed transport call can be recovered by a later scoped receipt', async t => {
  const f = fixture();
  t.after(() => f.clean());
  const { wa, sock, store } = f.open();
  const send = sock.sendMessage.bind(sock);
  sock.sendMessage = async (...args) => {
    await send(...args);
    throw new Error('transport stopped after writing');
  };
  await assert.rejects(wa.send(request), /delivery is uncertain/);
  await assert.rejects(wa.send(request), /delivery is uncertain/);
  assert.equal(sock.sent.length, 1);

  const key = { remoteJid: PEER, id: request.id, fromMe: true };
  sock.emit('message-receipt.update', [{ key, receipt: { userJid: PEER } }]);
  assert.equal(store.sendAttempt(ME, PEER, request.clientId)?.state, 'pending');
  sock.emit('message-receipt.update', [{ key, receipt: { userJid: PEER, receiptTimestamp: 100 } }]);
  sock.ack(PEER, request.id, '463');
  const confirmation = store.sendAttempt(ME, PEER, request.clientId);
  assert.equal(confirmation?.state, 'confirmed');
  assert.deepEqual(await wa.send(request), { ts: confirmation?.ts });
  assert.ok(store.pending(0).some(e => e.event === 'status'
    && e.updates.some(u => u.id === request.id && u.status === 3)));
  assert.equal(sock.sent.length, 1);
});
