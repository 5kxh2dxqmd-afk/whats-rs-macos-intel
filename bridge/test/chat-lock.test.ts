import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { test } from 'node:test';
import type { WASocket } from 'baileys';
import { Store } from '../src/store.ts';
import { WhatsApp } from '../src/wa.ts';

const ME = '15550000000@s.whatsapp.net';
const CHAT = '15550000001@s.whatsapp.net';
const LID = '100000001@lid';

const fakeSocket = () => ({
  ev: new EventEmitter(),
  ws: new EventEmitter(),
  user: { id: ME, name: 'Fixture', username: 'fixture' },
  getStatus: () => 'open',
  fetchBlocklist: async () => [],
  groupFetchAllParticipating: async () => ({}),
  authState: { keys: { set: async () => {}, get: async () => ({}) } },
  resyncAppState: async () => {},
  destroy: async () => {},
});

test('lock verification stays unknown without positive evidence from the current socket and account', async () => {
  const store = new Store(':memory:');
  const wa = new WhatsApp('.', store, () => {}, () => {});
  const sock = fakeSocket();
  const query = { account: ME, chat: CHAT };
  try {
    wa.attach(sock as unknown as WASocket, async () => {});
    sock.ev.emit('connection.update', { connection: 'open' });
    assert.equal(wa.chatLockState(query), 'unknown');
    sock.ev.emit('chats.lock', { id: CHAT, locked: true });
    assert.equal(wa.chatLockState(query), 'locked');
    assert.equal(wa.chatLockState({ ...query, account: LID }), 'unknown');
    sock.ev.emit('chats.lock', { id: CHAT, locked: false });
    assert.equal(wa.chatLockState(query), 'unknown');
    assert.deepEqual(store.lockedChats(), [CHAT]);
    sock.ev.emit('chats.lock', { id: CHAT, locked: true });
    sock.ev.emit('connection.update', { connection: 'close' });
    assert.equal(wa.chatLockState(query), 'unknown');
    const replacement = fakeSocket();
    wa.attach(replacement as unknown as WASocket, async () => {});
    replacement.ev.emit('connection.update', { connection: 'open' });
    sock.ev.emit('chats.lock', { id: CHAT, locked: true });
    assert.equal(wa.chatLockState(query), 'unknown');
    assert.deepEqual(store.lockedChats(), [CHAT]);
  } finally {
    await wa.close();
    store.close();
  }
});

test('positive lock evidence precedes history chat rows, follows aliases and survives acknowledgements', async () => {
  const store = new Store(':memory:');
  const wa = new WhatsApp('.', store, () => {}, () => {});
  const sock = fakeSocket();
  try {
    wa.attach(sock as unknown as WASocket, async () => {});
    sock.ev.emit('messaging-history.set', {
      contacts: [],
      messages: [],
      chats: [{ id: LID, locked: true }, { id: CHAT, locked: false }],
    });
    assert.deepEqual(store.pending(0).map(event => event.event), ['chatLock', 'chats']);
    sock.ev.emit('lid-mapping.update', { lid: LID, pn: CHAT });
    assert.deepEqual(store.lockedChats(), [LID, CHAT].sort());
    for (const event of store.pending(0)) store.ack(event.seq);
    assert.deepEqual(store.pending(0), []);
    assert.deepEqual(store.lockedChats(), [LID, CHAT].sort());
    store.wipe();
    assert.deepEqual(store.lockedChats(), []);
  } finally {
    await wa.close();
    store.close();
  }
});

test('the handshake lock list includes evidence behind the first outbox page', async () => {
  const store = new Store(':memory:');
  const wa = new WhatsApp('.', store, () => {}, () => {});
  const sock = fakeSocket();
  try {
    wa.attach(sock as unknown as WASocket, async () => {});
    for (let i = 0; i < 50; i++) store.push({ event: 'chats', chats: [{ id: CHAT }] });
    sock.ev.emit('chats.lock', { id: CHAT, locked: true });
    assert.ok(store.pending(0).every(event => event.event === 'chats'));
    assert.deepEqual(store.lockedChats(), [CHAT]);
  } finally {
    await wa.close();
    store.close();
  }
});
