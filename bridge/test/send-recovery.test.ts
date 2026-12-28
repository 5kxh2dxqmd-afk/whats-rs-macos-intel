import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setImmediate } from 'node:timers/promises';
import { test } from 'node:test';
import { proto } from 'baileys';
import type { WASocket } from 'baileys';
import { STATUS_CHAT } from '../src/statuses.ts';
import { Store } from '../src/store.ts';
import { WhatsApp } from '../src/wa.ts';

const ME = '919800000001@s.whatsapp.net';
const PEER = '919800000002@s.whatsapp.net';
const OTHER = '919800000003@s.whatsapp.net';
const LID = '1234567@lid';
const request = { chat: PEER, id: 'wire-1', clientId: 'client-1', text: 'synthetic text' };
const VCARD = 'BEGIN:VCARD\nVERSION:3.0\nFN:Alex\nEND:VCARD';

class Socket extends EventEmitter {
  ev = this;
  ws = new EventEmitter();
  sent: { chat: string; id: string }[] = [];
  writes: { chat: string; id: string; content: unknown; options: Record<string, unknown> }[] = [];
  relayed: { chat: string; id: string; message: unknown; options: Record<string, unknown> }[] = [];
  connected = true;
  user: { id: string };

  constructor(account: string) {
    super();
    this.user = { id: account };
  }

  getStatus() { return this.connected ? 'open' : 'close'; }
  async destroy() {}
  async logout() {}
  async fetchBlocklist() { return []; }
  async waUploadToServer() {
    return { mediaUrl: 'https://example.invalid/synthetic.jpg', directPath: '/synthetic.jpg' };
  }
  async sendMessage(chat: string, content: unknown, options: { messageId: string }) {
    this.sent.push({ chat, id: options.messageId });
    this.writes.push({ chat, id: options.messageId, content, options: { ...options } });
    return { key: { remoteJid: chat, id: options.messageId, fromMe: true }, messageTimestamp: 123 };
  }
  async relayMessage(chat: string, message: unknown, options: { messageId: string; statusJidList: string[] }) {
    this.relayed.push({ chat, id: options.messageId, message, options });
  }
  ack(chat = PEER, id = request.id, error?: string) {
    this.ws.emit('CB:ack,class:message', { attrs: { class: 'message', from: chat, id, error } });
  }
  statusAck(id: string, error?: string) {
    this.ws.emit('CB:ack,class:message', { attrs: { class: 'message', id, error } });
  }
  statusReady() {
    const mode = proto.SyncActionValue.StatusPrivacyAction.StatusDistributionMode;
    this.emit('contacts.upsert', [{ id: OTHER, name: 'Synthetic contact' }]);
    this.emit('settings.update', { setting: 'statusPrivacy', value: { mode: mode.CONTACTS } });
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

test('new send RPCs validate bounded client IDs and keep legacy sends unjournaled', async t => {
  const f = fixture();
  t.after(() => f.clean());
  const { wa, sock, store } = f.open();
  const poll = { chat: PEER, id: 'legacy-poll', question: 'When?', options: ['Now', 'Later'], selectableCount: 1 };
  const location = { chat: PEER, id: 'legacy-location', latitude: 1, longitude: 2 };
  const contact = { chat: PEER, id: 'legacy-contact', name: 'Alex', vcard: VCARD };
  for (const clientId of ['', '   ', 'x'.repeat(129), 7]) {
    await assert.rejects(wa.sendPoll({ ...poll, clientId } as never), /Invalid client message ID/);
    await assert.rejects(wa.sendLocation({ ...location, clientId } as never), /Invalid client message ID/);
    await assert.rejects(wa.sendContact({ ...contact, clientId } as never), /Invalid client message ID/);
    await assert.rejects(wa.replyInteractive({ chat: PEER, message: 'missing', id: 'bad', button: 0, clientId } as never),
      /Invalid client message ID/);
    await assert.rejects(wa.postStatus({ text: 'synthetic', background: 1, clientId } as never), /Invalid client message ID/);
  }
  assert.equal(sock.sent.length, 0);
  assert.equal(sock.relayed.length, 0);

  const legacy = wa.sendPoll(poll);
  await setImmediate();
  sock.ack(PEER, poll.id);
  assert.deepEqual(await legacy, { ts: 123 });
  assert.equal((sock.writes[0]!.content as { poll: { messageSecret?: Uint8Array } }).poll.messageSecret, undefined);
  assert.equal(store.sendAttempt(ME, PEER, poll.id), undefined);
});

test('poll client sends reuse the wire id and secret, coalesce and replay after restart', async t => {
  const f = fixture();
  t.after(() => f.clean());
  const { wa, sock, store } = f.open();
  const poll = {
    chat: PEER, id: 'poll-wire-1', clientId: 'poll-client-1',
    question: ' When? ', options: ['Now', ' Later '], selectableCount: 1, fresh: true,
  };
  const first = wa.sendPoll(poll);
  const duplicate = wa.sendPoll(poll);
  await assert.rejects(wa.sendPoll({ ...poll, options: ['Now', 'Maybe'] }), /different content/);
  await setImmediate();
  assert.equal(sock.sent.length, 1);
  assert.deepEqual(sock.sent[0], { chat: PEER, id: 'poll-wire-1' });
  const sentPoll = (sock.writes[0]!.content as { poll: { name: string; values: string[]; selectableCount: number; messageSecret: Uint8Array } }).poll;
  assert.equal(sentPoll.name, 'When?');
  assert.deepEqual(sentPoll.values, ['Now', 'Later']);
  assert.equal(sentPoll.selectableCount, 1);
  assert.ok(sentPoll.messageSecret instanceof Uint8Array);
  assert.equal(sentPoll.messageSecret.length, 32);
  const attempt = store.sendAttempt(ME, PEER, poll.clientId);
  assert.equal(attempt?.state, 'pending');
  assert.equal(attempt?.id, 'poll-wire-1');
  assert.equal(attempt?.secret, Buffer.from(sentPoll.messageSecret).toString('base64'));
  sock.ack(PEER, poll.id);
  assert.deepEqual(await Promise.all([first, duplicate]), [{ ts: 123 }, { ts: 123 }]);
  assert.equal(store.sendAttempt(ME, PEER, poll.clientId)?.state, 'confirmed');

  const { wa: reopened, sock: next, store: nextStore } = f.open();
  next.connected = false;
  assert.deepEqual(await reopened.sendPoll(poll), { ts: 123 });
  assert.equal(next.sent.length, 0);
  assert.equal(nextStore.sendAttempt(ME, PEER, poll.clientId)?.secret, attempt?.secret);
  await assert.rejects(reopened.sendPoll({ ...poll, question: 'Other' }), /different content/);
});

test('location client sends coalesce and recover from scoped positive status evidence', async t => {
  const f = fixture();
  t.after(() => f.clean());
  const { wa, sock, store } = f.open();
  const location = {
    chat: PEER, id: 'loc-wire-1', clientId: 'loc-client-1',
    latitude: 1.5, longitude: -2.25, name: ' Place ', fresh: true,
  };
  const first = wa.sendLocation(location);
  const duplicate = wa.sendLocation(location);
  await assert.rejects(wa.sendLocation({ ...location, latitude: 2 }), /different content/);
  await setImmediate();
  assert.equal(sock.sent.length, 1);
  assert.deepEqual((sock.writes[0]!.content as { location: unknown }).location, {
    degreesLatitude: 1.5, degreesLongitude: -2.25, name: 'Place', address: undefined,
  });
  assert.equal(store.sendAttempt(ME, PEER, location.clientId)?.state, 'pending');
  sock.ack(OTHER, location.id);
  sock.emit('messages.update', [{ key: { remoteJid: OTHER, id: location.id, fromMe: true }, update: { status: 2 } }]);
  assert.equal(store.sendAttempt(ME, PEER, location.clientId)?.state, 'pending');
  sock.emit('messages.update', [{
    key: { remoteJid: PEER, id: location.id, fromMe: true },
    update: { status: 2, messageTimestamp: 456 },
  }]);
  assert.deepEqual(await Promise.all([first, duplicate]), [{ ts: 456 }, { ts: 456 }]);
  assert.equal(store.sendAttempt(ME, PEER, location.clientId)?.state, 'confirmed');
  assert.ok(store.pending(0).some(e => e.event === 'status'
    && e.updates.some(u => u.id === location.id && u.status === 2)));

  const { wa: reopened, sock: next } = f.open();
  next.connected = false;
  assert.deepEqual(await reopened.sendLocation(location), { ts: 456 });
  assert.equal(next.sent.length, 0);
});

test('contact client sends never retransmit after transport failure and recover on a scoped receipt', async t => {
  const f = fixture();
  t.after(() => f.clean());
  const { wa, sock, store } = f.open();
  const contact = {
    chat: PEER, id: 'contact-wire-1', clientId: 'contact-client-1',
    name: 'Alex', vcard: VCARD, fresh: true,
  };
  const send = sock.sendMessage.bind(sock);
  sock.sendMessage = async (chat, content, options) => {
    await send(chat, content, options);
    throw new Error('transport stopped after writing');
  };
  await assert.rejects(wa.sendContact(contact), /delivery is uncertain/);
  await assert.rejects(wa.sendContact(contact), /delivery is uncertain/);
  assert.equal(sock.sent.length, 1);
  assert.equal(store.sendAttempt(ME, PEER, contact.clientId)?.state, 'pending');
  assert.deepEqual((sock.writes[0]!.content as { contacts: unknown }).contacts, {
    displayName: 'Alex', contacts: [{ displayName: 'Alex', vcard: VCARD }],
  });
  sock.emit('message-receipt.update', [{
    key: { remoteJid: PEER, id: contact.id, fromMe: true }, receipt: { userJid: PEER },
  }]);
  assert.equal(store.sendAttempt(ME, PEER, contact.clientId)?.state, 'pending');
  sock.emit('message-receipt.update', [{
    key: { remoteJid: PEER, id: contact.id, fromMe: true }, receipt: { userJid: PEER, receiptTimestamp: 100 },
  }]);
  const confirmed = store.sendAttempt(ME, PEER, contact.clientId);
  assert.equal(confirmed?.state, 'confirmed');
  assert.deepEqual(await wa.sendContact(contact), { ts: confirmed?.ts });
  assert.equal(sock.sent.length, 1);
});

test('interactive client replies journal after preflight without needing the source on replay', async t => {
  const f = fixture();
  t.after(() => f.clean());
  const { wa, sock, store } = f.open();
  const key = { remoteJid: PEER, id: 'menu', fromMe: false };
  sock.emit('messages.upsert', {
    type: 'notify',
    messages: [{
      key, messageTimestamp: 5,
      message: { listMessage: {
        description: 'Pick one', buttonText: 'Menu',
        listType: proto.Message.ListMessage.ListType.SINGLE_SELECT,
        sections: [{ title: 'Drinks', rows: [{ title: 'Tea', rowId: 'internal-tea' }] }],
      } },
    }],
  });
  const reply = { chat: PEER, message: 'menu', id: 'reply-wire-1', clientId: 'reply-client-1', button: 0, choice: 0 };
  await assert.rejects(wa.replyInteractive({ ...reply, id: 'bad', clientId: 'bad-client', choice: 1 }), /option unavailable/);
  assert.equal(store.sendAttempt(ME, PEER, 'bad-client'), undefined);
  const pending = wa.replyInteractive(reply);
  await setImmediate();
  assert.equal(sock.sent.length, 1);
  assert.deepEqual(sock.sent[0], { chat: PEER, id: 'reply-wire-1' });
  const content = sock.writes[0]!.content as { listReply: { singleSelectReply: { selectedRowId: string } } };
  assert.equal(content.listReply.singleSelectReply.selectedRowId, 'internal-tea');
  assert.equal((sock.writes[0]!.options.quoted as { key: { id: string } }).key.id, 'menu');
  sock.connected = false;
  sock.emit('connection.update', { connection: 'close' });
  await assert.rejects(pending, /delivery is uncertain/);
  store.dropRaw(PEER);

  const { wa: reopened, sock: next, store: nextStore } = f.open();
  await assert.rejects(reopened.replyInteractive(reply), /delivery is uncertain/);
  next.ack(PEER, reply.id);
  assert.deepEqual(await reopened.replyInteractive(reply), { ts: 123 });
  assert.equal(next.sent.length, 0);
  assert.equal(nextStore.sendAttempt(ME, PEER, reply.clientId)?.state, 'confirmed');
});

test('status client posts coalesce, reuse ids and recover through ack, status and receipt evidence', async t => {
  const f = fixture();
  t.after(() => f.clean());
  const { wa, sock, store } = f.open();
  sock.statusReady();
  const status = { text: 'Synthetic status', background: 0xff102030, clientId: 'status-client-1', id: 'status-wire-1' };
  const first = wa.postStatus(status);
  const duplicate = wa.postStatus(status);
  await assert.rejects(wa.postStatus({ ...status, text: 'changed' }), /different content/);
  await setImmediate();
  assert.equal(sock.relayed.length, 1);
  assert.equal(sock.relayed[0]!.chat, STATUS_CHAT);
  assert.equal(sock.relayed[0]!.id, status.id);
  assert.equal(store.sendAttempt(ME, STATUS_CHAT, status.clientId)?.state, 'pending');
  sock.statusAck(status.id);
  const [post, copy] = await Promise.all([first, duplicate]);
  assert.equal(post.id, status.id);
  assert.equal(post.sender, ME);
  assert.equal(post.fromMe, true);
  assert.equal(post.kind, 'text');
  assert.equal(post.text, status.text);
  assert.equal(post.background, status.background);
  assert.deepEqual(post, copy);
  assert.equal(store.sendAttempt(ME, STATUS_CHAT, status.clientId)?.state, 'confirmed');
  assert.equal(store.pending(0).filter(e => e.event === 'statusPosts'
    && e.posts.some(p => p.id === status.id)).length, 1);

  const { wa: reopened, sock: next, store: nextStore } = f.open();
  next.connected = false;
  assert.deepEqual(await reopened.postStatus(status), post);
  assert.equal(next.relayed.length, 0);
  await assert.rejects(reopened.postStatus({ ...status, text: 'other' }), /different content/);
  assert.equal(nextStore.sendAttempt(ME, STATUS_CHAT, status.clientId)?.state, 'confirmed');

  const relay = sock.relayMessage.bind(sock);
  sock.relayMessage = async (...args) => {
    await relay(...args);
    sock.statusAck(args[2].messageId);
  };
  const derived = { text: 'Derived status', background: 0x11223344, clientId: 'status-client-2' };
  const derivedPost = wa.postStatus(derived);
  await setImmediate();
  const derivedId = sock.relayed.at(-1)!.id;
  assert.match(derivedId, /^3EB0[0-9A-F]{18}$/);
  assert.equal((await derivedPost).id, derivedId);
  sock.relayMessage = relay;
  assert.equal((await reopened.postStatus(derived)).id, derivedId);
});

test('uncertain status posts never retransmit and recover once from scoped late evidence', async t => {
  const f = fixture();
  t.after(() => f.clean());
  const { wa, sock, store } = f.open();
  sock.statusReady();
  const relay = sock.relayMessage.bind(sock);
  sock.relayMessage = async (...args) => {
    await relay(...args);
    throw new Error('relay stopped after writing');
  };
  const status = { text: 'Uncertain status', background: 1, clientId: 'status-client-3', id: 'status-wire-3' };
  await assert.rejects(wa.postStatus(status), /delivery is uncertain/);
  await assert.rejects(wa.postStatus(status), /delivery is uncertain/);
  assert.equal(sock.relayed.length, 1);
  assert.equal(store.sendAttempt(ME, STATUS_CHAT, status.clientId)?.state, 'pending');
  sock.emit('messages.update', [{ key: { remoteJid: OTHER, id: status.id, fromMe: true }, update: { status: 2 } }]);
  sock.emit('messages.update', [{ key: { remoteJid: STATUS_CHAT, id: status.id, fromMe: false }, update: { status: 2 } }]);
  assert.equal(store.sendAttempt(ME, STATUS_CHAT, status.clientId)?.state, 'pending');
  sock.emit('messages.update', [{
    key: { remoteJid: STATUS_CHAT, id: status.id, fromMe: true }, update: { status: 2 },
  }]);
  assert.equal(store.sendAttempt(ME, STATUS_CHAT, status.clientId)?.state, 'confirmed');
  const recovered = await wa.postStatus(status);
  assert.equal(recovered.id, status.id);
  assert.equal(recovered.text, status.text);
  assert.equal(store.pending(0).filter(e => e.event === 'statusPosts'
    && e.posts.some(p => p.id === status.id)).length, 1);
  assert.equal(sock.relayed.length, 1);

  const receiptStatus = { text: 'Receipt status', background: 2, clientId: 'status-client-4', id: 'status-wire-4' };
  await assert.rejects(wa.postStatus(receiptStatus), /delivery is uncertain/);
  assert.equal(sock.relayed.length, 2);
  sock.emit('message-receipt.update', [{
    key: { remoteJid: STATUS_CHAT, id: receiptStatus.id, fromMe: true },
    receipt: { userJid: OTHER, receiptTimestamp: 100 },
  }]);
  assert.equal(store.sendAttempt(ME, STATUS_CHAT, receiptStatus.clientId)?.state, 'confirmed');
  assert.equal((await wa.postStatus(receiptStatus)).id, receiptStatus.id);
  assert.equal(sock.relayed.length, 2);

  sock.relayMessage = relay;
  const refusedStatus = { text: 'Refused status', background: 3, clientId: 'status-client-5', id: 'status-wire-5' };
  const refused = wa.postStatus(refusedStatus);
  await setImmediate();
  assert.equal(sock.relayed.length, 3);
  sock.statusAck(refusedStatus.id, '463');
  await assert.rejects(refused, /refused.*463/);
  await assert.rejects(wa.postStatus(refusedStatus), /refused.*463/);
  assert.equal(sock.relayed.length, 3);
  const { wa: reopened, sock: next } = f.open();
  next.statusReady();
  await assert.rejects(reopened.postStatus(refusedStatus), /refused.*463/);
  assert.equal(next.relayed.length, 0);
  assert.equal((await reopened.postStatus(status)).id, status.id);
});

test('status image client posts replay from the attempt journal after the source file is gone', async t => {
  const f = fixture();
  t.after(() => f.clean());
  const { wa, sock, store } = f.open();
  sock.statusReady();
  const path = join(f.dir, 'status.jpg');
  writeFileSync(path, Buffer.from([0xff, 0xd8, 0xff, 0xd9]));
  const status = { path, caption: 'Synthetic picture', clientId: 'status-image-client', id: 'status-image-wire' };
  const posted = wa.postStatus(status);
  for (let i = 0; i < 100 && !sock.relayed.length; i++) await new Promise(resolve => setTimeout(resolve, 5));
  assert.equal(sock.relayed.length, 1);
  assert.equal(sock.relayed[0]!.id, status.id);
  sock.statusAck(status.id);
  const story = await posted;
  assert.equal(story.kind, 'image');
  assert.equal(story.text, 'Synthetic picture');
  assert.equal(store.sendAttempt(ME, STATUS_CHAT, status.clientId)?.state, 'confirmed');
  rmSync(path);

  const { wa: reopened, sock: next } = f.open();
  next.connected = false;
  assert.deepEqual(await reopened.postStatus(status), story);
  assert.equal(next.relayed.length, 0);
  await assert.rejects(reopened.postStatus({ ...status, caption: 'different' }), /different content/);
  assert.equal(next.relayed.length, 0);
});

test('logout settles pending client sends and wipes attempts before another account uses the store', async t => {
  const f = fixture();
  t.after(() => f.clean());
  const { wa, sock, store } = f.open();
  const location = { chat: PEER, id: 'loc-wire-logout', clientId: 'shared-client', latitude: 0, longitude: 0 };
  const pending = wa.sendLocation(location);
  await setImmediate();
  assert.equal(sock.sent.length, 1);
  const failed = assert.rejects(pending, /delivery is uncertain|offline/);
  const loggingOut = wa.logout();
  await failed;
  await loggingOut;
  assert.equal(sock.sent.length, 1);
  assert.equal(store.sendAttempt(ME, PEER, location.clientId), undefined);

  const { wa: nextWa, sock: nextSock, store: nextStore } = f.open(OTHER);
  const nextSend = nextWa.sendLocation(location);
  await setImmediate();
  assert.equal(nextSock.sent.length, 1);
  nextSock.ack(PEER, location.id);
  assert.deepEqual(await nextSend, { ts: 123 });
  assert.equal(nextStore.sendAttempt(OTHER, PEER, location.clientId)?.state, 'confirmed');
  assert.equal(nextStore.sendAttempt(ME, PEER, location.clientId), undefined);
});
