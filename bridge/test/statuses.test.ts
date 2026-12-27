import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, test } from 'node:test';
import { deflateSync } from 'node:zlib';
import { proto } from 'baileys';
import type { WAMessageKey, WASocket } from 'baileys';
import { STATUS_CHAT, statusAudience, statusHistory, storyExpiry } from '../src/statuses.ts';
import { Store } from '../src/store.ts';
import { WhatsApp } from '../src/wa.ts';

const ME = '15550000000@s.whatsapp.net';
const A = '15550000001@s.whatsapp.net';
const B = '15550000002@s.whatsapp.net';
const A_LID = '100000001@lid';
const UNKNOWN_LID = '100000099@lid';
const Mode = proto.SyncActionValue.StatusPrivacyAction.StatusDistributionMode;
const now = () => Math.floor(Date.now() / 1000);

class FakeSocket {
  ev = new EventEmitter();
  ws = new EventEmitter();
  user = { id: ME, name: 'Synthetic account' };
  sends: { chat: string; audience: string[]; message: proto.IMessage }[] = [];
  reads: WAMessageKey[][] = [];
  readPrivacy = 'all';
  blocked: string[] = [];
  ackError?: string;

  getStatus() { return 'open' }
  async fetchBlocklist() { return this.blocked }
  async fetchPrivacySettings() { return { readreceipts: this.readPrivacy } }
  async waUploadToServer() {
    return { mediaUrl: 'https://example.invalid/synthetic.jpg', directPath: '/synthetic.jpg' };
  }
  async readMessages(keys: WAMessageKey[]) { this.reads.push(keys) }
  async relayMessage(chat: string, message: proto.IMessage, options: { messageId: string; statusJidList: string[] }) {
    this.sends.push({ chat, audience: options.statusJidList, message });
    this.ws.emit('CB:ack,class:message', { attrs: { id: options.messageId, error: this.ackError } });
  }
  async destroy() {}
}

let dir: string, store: Store, sock: FakeSocket, wa: WhatsApp;

beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), 'dak-statuses-'));
  store = new Store(join(dir, 'bridge.db'));
  sock = new FakeSocket();
  wa = new WhatsApp(dir, store, () => {}, () => {});
  wa.attach(sock as unknown as WASocket, async () => {});
});

afterEach(async () => {
  await wa.close();
  store.close();
  rmSync(dir, { recursive: true, force: true });
});

const privacy = (value: proto.SyncActionValue.IStatusPrivacyAction) =>
  sock.ev.emit('settings.update', { setting: 'statusPrivacy', value });
const receive = (id: string, ts = now(), message: proto.IMessage = { extendedTextMessage: { text: 'Test' } }) =>
  sock.ev.emit('messages.upsert', {
    type: 'notify',
    messages: [{ key: { remoteJid: STATUS_CHAT, participant: A, id, fromMe: false }, messageTimestamp: ts, message }],
  });
const draft = { text: 'Synthetic post', background: 0xff102030 };

test('a missing, malformed, empty or unresolved restricted audience never reaches relay', async () => {
  sock.ev.emit('contacts.upsert', [{ id: A, name: 'Synthetic saved contact' }]);
  for (const setting of [
    {},
    { mode: 100 as typeof Mode.CONTACTS },
    { mode: Mode.ALLOW_LIST, userJid: [] },
    { mode: Mode.ALLOW_LIST, userJid: [A, STATUS_CHAT] },
    { mode: Mode.DENY_LIST, userJid: [] },
    { mode: Mode.DENY_LIST, userJid: [UNKNOWN_LID] },
    { mode: Mode.CUSTOM_LIST, customLists: [{ isSelected: false, userJid: [A] }] },
    { mode: Mode.CONTACTS, modes: [Mode.CONTACTS, Mode.ALLOW_LIST] },
  ]) {
    privacy(setting);
    await assert.rejects(wa.postStatus(draft), /audience|No contacts/);
  }
  assert.deepEqual(sock.sends, []);
});

test('the synchronized allowlist, deduplicated through aliases, is exactly what gets sent', async () => {
  sock.ev.emit('contacts.upsert', [{ id: A_LID, name: 'Synthetic saved contact', phoneNumber: A }, { id: B, name: 'Another contact' }]);
  privacy({ mode: Mode.ALLOW_LIST, userJid: [A, A_LID, ME] });
  const posted = await wa.postStatus(draft);
  assert.equal(posted.sender, ME);
  assert.equal(posted.background, draft.background);
  assert.equal(posted.fromMe, true);
  assert.deepEqual(sock.sends.map(({ chat, audience }) => ({ chat, audience })), [{ chat: STATUS_CHAT, audience: [A] }]);
  assert.equal(sock.sends[0]?.message.extendedTextMessage?.text, draft.text);
  assert.ok(store.pending(0).some(e => e.event === 'statusPosts'));
});

test('denylist matching requires confirmed aliases and excludes unresolved contacts', () => {
  assert.deepEqual(
    statusAudience({ mode: Mode.DENY_LIST, userJid: [A_LID] }, [A, A_LID, B, UNKNOWN_LID], new Set(), jid => jid === A_LID ? A : jid),
    [B],
  );
});

test('the status privacy setting is lost when a socket is replaced', async () => {
  privacy({ mode: Mode.ALLOW_LIST, userJid: [A] });
  wa.attach(new FakeSocket() as unknown as WASocket, async () => {});
  await assert.rejects(wa.postStatus(draft), /audience/);
});

test('contacts mode uses saved contacts and clears a removed contact', async () => {
  sock.ev.emit('messaging-history.set', { contacts: [{ id: B, name: 'A conversation name' }], messages: [], chats: [] });
  privacy({ mode: Mode.CONTACTS });
  await assert.rejects(wa.postStatus(draft), /No contacts/);
  sock.ev.emit('contacts.upsert', [{ id: A, name: 'A saved contact' }]);
  await wa.postStatus(draft);
  assert.deepEqual(sock.sends.map(send => send.audience), [[A]]);
  sock.ev.emit('contacts.update', [{ id: A, name: undefined, notify: undefined }]);
  await assert.rejects(wa.postStatus(draft), /No contacts/);
});

test('a rejected post does not appear in the feed', async () => {
  privacy({ mode: Mode.ALLOW_LIST, userJid: [A] });
  sock.ackError = '403';
  await assert.rejects(wa.postStatus(draft), /refused/);
  assert.ok(!store.pending(0).some(e => e.event === 'statusPosts'));
});

test('image posting rechecks the audience after upload and relays only to the current members', async () => {
  const path = join(dir, 'fixture.jpg');
  // A synthetic JPEG marker envelope is enough to exercise upload and relay.
  writeFileSync(path, Buffer.from([0xff, 0xd8, 0xff, 0xd9]));
  privacy({ mode: Mode.ALLOW_LIST, userJid: [A] });
  const upload = sock.waUploadToServer;
  sock.waUploadToServer = async () => {
    privacy({ mode: Mode.ALLOW_LIST, userJid: [B] });
    return upload();
  };
  const post = await wa.postStatus({ path, caption: 'Fixture picture' });
  assert.equal(post.kind, 'image');
  assert.equal(post.text, 'Fixture picture');
  assert.deepEqual(sock.sends.map(send => send.audience), [[B]]);
  assert.ok(sock.sends[0]?.message.imageMessage?.directPath);
});

test('a post cannot use a blocklist fetched before a reconnect', async () => {
  privacy({ mode: Mode.ALLOW_LIST, userJid: [A] });
  sock.fetchBlocklist = async () => {
    sock.ev.emit('connection.update', { connection: 'close' });
    privacy({ mode: Mode.ALLOW_LIST, userJid: [B] });
    return [];
  };
  await assert.rejects(wa.postStatus(draft), /offline/);
  assert.deepEqual(sock.sends, []);
  assert.ok(!store.pending(0).some(e => e.event === 'statusPosts'));
});

test('a receipt cannot use permission fetched before a reconnect', async () => {
  receive('live');
  sock.fetchPrivacySettings = async () => {
    sock.ev.emit('connection.update', { connection: 'close' });
    return { readreceipts: 'all' };
  };
  await assert.rejects(wa.viewStatus({ id: 'live', sender: A }), /offline/);
  assert.deepEqual(sock.reads, []);
});

test('expired and revoked posts cannot be read; reception does not send read receipts', async () => {
  const cutoff = now() - 86400;
  assert.equal(storyExpiry(cutoff, cutoff + 86400), undefined);
  receive('expired', cutoff);
  receive('live');
  receive('once', now(), { viewOnceMessage: { message: { imageMessage: { caption: 'Do not open' } } } });
  await wa.read({ chat: STATUS_CHAT, ids: ['live'] });
  assert.deepEqual(sock.reads, []);
  assert.deepEqual(store.pending(0).flatMap(e => e.event === 'statusPosts' ? e.posts.map(p => p.id) : []), ['live']);

  sock.readPrivacy = 'none';
  await wa.viewStatus({ id: 'live', sender: A });
  assert.deepEqual(sock.reads, []);
  sock.readPrivacy = 'all';
  await assert.rejects(wa.viewStatus({ id: 'expired', sender: A }), /unavailable/);
  await assert.rejects(wa.viewStatus({ id: 'live', sender: B }), /unavailable/);
  await wa.viewStatus({ id: 'live', sender: A });
  assert.deepEqual(sock.reads, [[{ remoteJid: STATUS_CHAT, fromMe: false, participant: A, id: 'live' }]]);

  receive('revoke', now(), { protocolMessage: { type: proto.Message.ProtocolMessage.Type.REVOKE, key: { id: 'live' } } });
  assert.ok(store.pending(0).some(e => e.event === 'statusRevoked' && e.id === 'live'));
  receive('live');
  await assert.rejects(wa.viewStatus({ id: 'live', sender: A }), /unavailable/);
});

test('only another device of this account can mark a status seen here', () => {
  const receipt = (from: string, type: string) => sock.ws.emit('CB:receipt', {
    attrs: { from, recipient: STATUS_CHAT, type, id: 'first' },
    content: [{ tag: 'list', attrs: {}, content: [{ tag: 'item', attrs: { id: 'second' } }] }],
  });
  receipt(A, 'read-self');
  receipt(ME, 'read');
  assert.ok(!store.pending(0).some(e => e.event === 'statusViewed'));
  receipt(ME, 'read-self');
  assert.deepEqual(store.pending(0).flatMap(e => e.event === 'statusViewed' ? [e.id] : []), ['first', 'second']);
  assert.deepEqual(sock.reads, []);
});

test('the status bootstrap contains only statuses and is ignored from other accounts', async () => {
  const syncType = proto.HistorySync.HistorySyncType.INITIAL_STATUS_V3;
  const fixture = proto.HistorySync.encode({
    syncType,
    statusV3Messages: [
      { key: { remoteJid: STATUS_CHAT, participant: A, id: 'story' }, messageTimestamp: now(), message: { conversation: 'Fixture' } },
      { key: { remoteJid: A, id: 'not-a-story' }, messageTimestamp: now(), message: { conversation: 'Exclude' } },
    ],
  }).finish();
  const message = {
    key: { id: 'sync', remoteJid: ME, fromMe: true },
    message: { protocolMessage: {
      type: proto.Message.ProtocolMessage.Type.HISTORY_SYNC_NOTIFICATION,
      historySyncNotification: { syncType, initialHistBootstrapInlinePayload: deflateSync(fixture) },
    } },
  };
  const noHost = () => { throw new Error('inline history does not use the network') };
  assert.deepEqual((await statusHistory(message, noHost)).map(post => post.key.id), ['story']);
  assert.deepEqual(await statusHistory({ ...message, key: { ...message.key, fromMe: false } }, noHost), []);
});
