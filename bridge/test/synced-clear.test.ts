import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { test } from 'node:test';
import { chatModificationToAppPatch } from 'baileys';
import type { WASocket } from 'baileys';
import { Store } from '../src/store.ts';
import { supportsClearKeepStarred, supportsClearKeepStarredWith, WhatsApp } from '../src/wa.ts';

const ME = '919800000009@s.whatsapp.net';
const CHAT = '919800000011@s.whatsapp.net';
const OTHER = '919800000012@s.whatsapp.net';

function socket(account = ME) {
  const calls: any[] = [];
  const ev = Object.assign(new EventEmitter(), { isBuffering: () => false });
  const sock = {
    ev,
    ws: new EventEmitter(),
    user: { id: account, name: 'Fixture' },
    getStatus: () => 'open',
    calls,
    emit(name: string, ...args: any[]) { return ev.emit(name, ...args); },
    async chatModify(...args: any[]) { calls.push(['modify', ...args]); },
    authState: { creds: { me: { id: account } }, keys: { set: async () => {}, get: async () => ({}) } },
    async destroy() {},
    async groupFetchAllParticipating() { return {}; },
    async fetchBlocklist() { return []; },
  };
  return sock;
}

function setup(clearSupport = false) {
  const store = new Store(':memory:');
  const events: any[] = [];
  const sock = socket();
  const wa = new WhatsApp('.', store, e => events.push(e), () => {}, () => true, () => clearSupport);
  wa.attach(sock as unknown as WASocket, async () => {});
  const drain = () => {
    const page = store.pending(0);
    if (page.length) store.ack(page[page.length - 1]!.seq);
    return page.map(({ seq, ...event }) => event as any);
  };
  const receiveRaw = (id: string, ts: number, extra: object = {}, chat = CHAT) => {
    sock.emit('messages.upsert', {
      type: 'notify',
      messages: [{
        key: { remoteJid: chat, id, fromMe: false },
        message: { conversation: id },
        messageTimestamp: ts,
        ...extra,
      }],
    });
  };
  const receive = (id: string, ts: number, extra: object = {}, chat = CHAT) => {
    receiveRaw(id, ts, extra, chat);
    return drain();
  };
  return { store, events, sock, wa, drain, receive, receiveRaw };
}

test('the keep-starred probe accepts only the verified upstream flag and rejects the npm pin', () => {
  const jid = '10000000@s.whatsapp.net';
  const lastMessages = [{ key: { remoteJid: jid, id: 'fixture', fromMe: true }, messageTimestamp: 1 }];
  let pinIsSafe = false;
  try {
    const change = (keepStarred: boolean) => ({ clear: true as const, keepStarred, lastMessages });
    const keep = chatModificationToAppPatch(change(true), jid);
    const drop = chatModificationToAppPatch(change(false), jid);
    pinIsSafe = keep.index[2] === '0' && drop.index[2] === '1';
  } catch {}
  assert.equal(supportsClearKeepStarred(), pinIsSafe);
  const candidate = (change: any, chat: string) => ({
    index: ['clearChat', chat, change.keepStarred ? '0' : '1', '0'],
    syncAction: { clearChatAction: { messageRange: {
      lastMessageTimestamp: 1,
      messages: [{ key: { id: 'fixture', remoteJid: chat } }],
    } } },
  });
  assert.equal(supportsClearKeepStarredWith(candidate), true);
  assert.equal(supportsClearKeepStarredWith((_change: any, chat: string) => ({
    index: ['clearChat', chat, '1', '0'],
    syncAction: { clearChatAction: { messageRange: {
      lastMessageTimestamp: 1,
      messages: [{ key: { id: 'fixture', remoteJid: chat } }],
    } } },
  })), false);
  assert.equal(supportsClearKeepStarredWith(() => { throw new Error('fixture'); }), false);
  assert.equal(supportsClearKeepStarredWith((change: any, chat: string) => ({
    index: ['clearChat', chat, change.keepStarred ? '0' : '1', '0'],
    syncAction: { clearChatAction: { messageRange: {
      lastMessageTimestamp: 2,
      messages: [{ key: { id: 'fixture', remoteJid: chat } }],
    } } },
  })), false);
});

test('synced clear keeps stars and same-second arrivals and absorbs duplicate own echoes', async () => {
  const { store, sock, wa, drain, receive, receiveRaw } = setup(true);
  try {
    receive('old', 4);
    receive('star', 5);
    receive('anchor', 6);
    sock.emit('messages.update', [{ key: { remoteJid: CHAT, id: 'star' }, update: { starred: true } }]);
    drain();
    const boundary = { chat: CHAT, id: 'anchor', ts: 6 };
    const request = { boundary, scope: ['old', 'star', 'anchor'], starred: [] };
    assert.equal(wa.clearKeepStarredAvailable(boundary), true);
    await assert.rejects(wa.clearKeepStarred({ ...request, boundary: { ...boundary, chat: OTHER } }), /invalid clear boundary/);
    await assert.rejects(wa.clearKeepStarred({ ...request, scope: ['anchor'] }), /changed/);
    let sent: any;
    sock.chatModify = async (change: any, chat: string) => {
      sent = { change, chat };
      receiveRaw('same-second', 6);
    };
    assert.equal(await wa.clearKeepStarred(request), null);
    assert.equal(sent.chat, CHAT);
    assert.equal(sent.change.clear, true);
    assert.equal(sent.change.keepStarred, true);
    const key = sent.change.lastMessages[0].key;
    assert.equal(key.id, 'anchor');
    const range = { id: CHAT, keepStarred: true, messageRange: { lastMessageTimestamp: 6, messages: [{ key }] } };
    sock.emit('chats.clear', range);
    sock.emit('chats.clear', range);
    assert.deepEqual(drain().filter(event => event.event === 'chatClearRange'), [
      { event: 'chatClearRange', chat: CHAT, through: 6, keepStarred: true, scope: ['old', 'anchor'] },
    ]);
    assert.equal(store.getRaw(CHAT, 'old'), undefined);
    assert.equal(store.getRaw(CHAT, 'anchor'), undefined);
    for (const id of ['star', 'same-second']) assert.ok(store.getRaw(CHAT, id));
    receive('old', 4);
    assert.equal(store.getRaw(CHAT, 'old'), undefined);
    assert.deepEqual(drain(), []);
  } finally {
    await wa.close();
    store.close();
  }
});

test('an own echo released during the RPC applies the reviewed scope once', async () => {
  const { store, sock, wa, drain, receive } = setup(true);
  try {
    receive('old', 4);
    receive('anchor', 6);
    drain();
    sock.chatModify = async (change: any) => {
      sock.emit('chats.clear', {
        id: CHAT, keepStarred: true, messageRange: {
          lastMessageTimestamp: 6, messages: [{ key: change.lastMessages[0].key }],
        },
      });
    };
    await wa.clearKeepStarred({
      boundary: { chat: CHAT, id: 'anchor', ts: 6 },
      scope: ['old', 'anchor'], starred: [],
    });
    assert.deepEqual(drain().filter(event => event.event === 'chatClearRange'), [
      { event: 'chatClearRange', chat: CHAT, through: 6, keepStarred: true, scope: ['old', 'anchor'] },
    ]);
    assert.equal(store.getRaw(CHAT, 'old'), undefined);
    assert.equal(store.getRaw(CHAT, 'anchor'), undefined);
  } finally {
    await wa.close();
    store.close();
  }
});

test('remote chats.clear needs a bounded range, keeps stars, and ignores a replaced socket', async () => {
  const { store, sock, wa, drain, receive } = setup();
  try {
    receive('old', 5);
    receive('star', 5, { starred: true });
    receive('newer', 7);
    drain();
    sock.emit('chats.clear', { id: CHAT, keepStarred: true, messageRange: {} });
    assert.ok(store.getRaw(CHAT, 'old'));
    assert.deepEqual(drain(), []);
    sock.emit('chats.clear', { id: CHAT, keepStarred: true, messageRange: { lastSystemMessageTimestamp: 5 } });
    assert.equal(store.getRaw(CHAT, 'old'), undefined);
    assert.ok(store.getRaw(CHAT, 'star'));
    assert.ok(store.getRaw(CHAT, 'newer'));
    assert.deepEqual(drain(), [{ event: 'chatClearRange', chat: CHAT, through: 5, keepStarred: true }]);
    const replacement = socket();
    wa.attach(replacement as unknown as WASocket, async () => {});
    sock.emit('chats.clear', { id: CHAT, keepStarred: false, messageRange: { lastMessageTimestamp: 5 } });
    assert.ok(store.getRaw(CHAT, 'star'));
    replacement.emit('chats.clear', { id: CHAT, keepStarred: false, messageRange: { lastMessageTimestamp: 5 } });
    assert.equal(store.getRaw(CHAT, 'star'), undefined);
    assert.ok(store.getRaw(CHAT, 'newer'));
    assert.deepEqual(drain(), [{ event: 'chatClearRange', chat: CHAT, through: 5, keepStarred: false }]);
  } finally {
    await wa.close();
    store.close();
  }
});

test('clear availability follows the live socket and refuses locked chats', async () => {
  const { store, sock, wa, drain, receive } = setup(true);
  try {
    receive('anchor', 6);
    drain();
    const boundary = { chat: CHAT, id: 'anchor', ts: 6 };
    assert.equal(wa.clearKeepStarredAvailable(boundary), true);
    assert.equal(wa.clearKeepStarredAvailable({ ...boundary, chat: OTHER }), false);
    assert.equal(wa.clearKeepStarredAvailable({ ...boundary, ts: 7 }), false);
    store.rememberChatLock(CHAT);
    assert.equal(wa.clearKeepStarredAvailable(boundary), false);
    await assert.rejects(wa.clearKeepStarred({
      boundary, scope: ['anchor'], starred: [],
    }), /invalid clear boundary/);
  } finally {
    await wa.close();
    store.close();
  }
});
