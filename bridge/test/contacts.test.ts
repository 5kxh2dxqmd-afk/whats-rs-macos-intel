import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, test } from 'node:test';
import type { WASocket } from 'baileys';
import { Store } from '../src/store.ts';
import { WhatsApp } from '../src/wa.ts';

const ME = '919800000009@s.whatsapp.net';
const ME_LID = '90000000000009@lid';
const PEER = '919800000011@s.whatsapp.net';
const PEER2 = '919800000012@s.whatsapp.net';
const LID = '12345678901234@lid';
const GROUP = '120363000000000001@g.us';
const TS = 1_700_000_000;

class FakeSocket extends EventEmitter {
  user: { id: string; lid?: string; name?: string } | undefined = { id: ME, lid: ME_LID, name: 'Me' };
  authState = { creds: { me: { id: ME, lid: ME_LID } } };
  ev = this;
  getStatus() { return 'open'; }
  async destroy() {}
}

let dir: string, store: Store, sock: FakeSocket, wa: WhatsApp;

beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), 'dak-contacts-'));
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

const out = () => store.pending(0).map(({ seq, ...e }) => e as any);
const drain = () => {
  const page = store.pending(0);
  if (page.length) store.ack(page[page.length - 1]!.seq);
  return page.map(({ seq, ...e }) => e as any);
};
const msg = (id: string, chat: string, extra: Record<string, unknown> = {}) => ({
  key: { remoteJid: chat, id, fromMe: false },
  message: { conversation: 'hello' },
  messageTimestamp: TS,
  ...extra,
});
const receive = (m: any, type: 'notify' | 'append' = 'notify') => sock.emit('messages.upsert', { messages: [m], type });

test('saved contact names stay separate from business verified and push names', () => {
  sock.emit('contacts.upsert', [{ id: PEER, name: '  Meera Saved  ', notify: 'Meera Push', verifiedName: 'Meera Business' }]);
  assert.deepEqual(out(), [{ event: 'contacts', contacts: [{ id: PEER, name: 'Meera Saved', notify: 'Meera Push' }] }]);
  drain();

  // A business update carries verifiedName without a saved name. It fills the
  // chat's available name, never the saved contact name or the notify slot.
  sock.emit('contacts.update', [{ id: PEER, notify: 'New Push', verifiedName: 'Meera Business' }]);
  assert.deepEqual(out(), [
    { event: 'contacts', contacts: [{ id: PEER, notify: 'New Push' }] },
    { event: 'chats', chats: [{ id: PEER, name: 'Meera Business' }] },
  ]);
  drain();

  // A contact with no saved name still exposes its business name separately.
  sock.emit('contacts.upsert', [{ id: PEER2, notify: 'Cafe Push', verifiedName: 'Cafe Verified' }]);
  assert.deepEqual(out(), [
    { event: 'contacts', contacts: [{ id: PEER2, notify: 'Cafe Push' }] },
    { event: 'chats', chats: [{ id: PEER2, name: 'Cafe Verified' }] },
  ]);
  drain();

  // Group contact rows never title groups; blank/whitespace names produce no events.
  sock.emit('contacts.upsert', [{ id: GROUP, name: 'Leaked Member', notify: 'Leak Push', verifiedName: 'Leak Business' }]);
  sock.emit('contacts.update', [{ id: PEER, name: '   ', notify: '   ', verifiedName: '   ' }]);
  assert.deepEqual(out(), []);
});

test('LID/PN aliases normalize, ignore non-person targets, and follow a reused LID', () => {
  sock.emit('lid-mapping.update', { lid: LID, pn: PEER });
  assert.deepEqual(out(), [{ event: 'merge', from: LID, to: PEER }]);
  assert.equal(store.alias(LID), PEER);
  drain();

  // Reversed or repeated mappings do not merge twice; group/broadcast targets are rejected.
  sock.emit('lid-mapping.update', { lid: PEER, pn: LID });
  sock.emit('lid-mapping.update', { lid: LID, pn: GROUP });
  sock.emit('lid-mapping.update', { lid: LID, pn: 'status@broadcast' });
  assert.deepEqual(out(), []);
  assert.equal(store.alias(LID), PEER);

  receive(msg('BEFORE', LID));
  assert.deepEqual(drain(), [
    { event: 'messages', origin: 'live', messages: [{ id: 'BEFORE', chat: PEER, sender: PEER, fromMe: false, ts: TS, kind: 'text', text: 'hello', status: 3 }] },
  ]);
  assert.ok(store.getRaw(PEER, 'BEFORE'));

  // The same LID is reassigned to another phone number: only the alias row and
  // any rows still under the LID move; earlier rows under the old PN stay put.
  sock.emit('lid-mapping.update', { lid: LID, pn: PEER2 });
  assert.deepEqual(out(), [{ event: 'merge', from: LID, to: PEER2 }]);
  assert.equal(store.alias(LID), PEER2);
  drain();

  receive(msg('AFTER', LID));
  assert.deepEqual(drain(), [
    { event: 'messages', origin: 'live', messages: [{ id: 'AFTER', chat: PEER2, sender: PEER2, fromMe: false, ts: TS, kind: 'text', text: 'hello', status: 3 }] },
  ]);
  assert.ok(store.getRaw(PEER, 'BEFORE'));
  assert.ok(store.getRaw(PEER2, 'AFTER'));
});

test('history sync learns LID mappings and keeps group/contact names in their lanes', () => {
  sock.emit('messaging-history.set', {
    chats: [
      { id: LID, lidJid: LID, pnJid: PEER, name: 'History Chat Name', conversationTimestamp: TS, unreadCount: 2 },
      { id: GROUP, name: 'Football' },
      { id: PEER2, displayName: 'Display Name Only', conversationTimestamp: TS + 1 },
    ],
    contacts: [
      { id: LID, lid: LID, phoneNumber: PEER, name: 'Saved Meera', notify: 'Meera Push' },
      { id: GROUP, name: 'Leaked Group Name', notify: 'Leak Push' },
      { id: PEER2, notify: 'Cafe Push', verifiedName: 'Cafe Verified' },
    ],
    messages: [msg('H1', LID)],
    lidPnMappings: [{ lid: LID, pn: PEER }],
    progress: 30,
  });

  const events = out();
  assert.deepEqual(events.map(e => e.event), ['merge', 'contacts', 'chats', 'chats', 'messages']);
  assert.deepEqual(events[0], { event: 'merge', from: LID, to: PEER });
  assert.deepEqual(events[1], {
    event: 'contacts',
    contacts: [
      { id: PEER, name: 'Saved Meera', notify: 'Meera Push' },
      { id: PEER2, notify: 'Cafe Push' },
    ],
  });
  assert.deepEqual(events[2], { event: 'chats', chats: [{ id: PEER2, name: 'Cafe Verified' }] });
  assert.deepEqual(events[3], {
    event: 'chats',
    chats: [
      { id: PEER, name: 'History Chat Name', ts: TS, unread: 2 },
      { id: GROUP, name: 'Football' },
      { id: PEER2, name: 'Display Name Only', ts: TS + 1 },
    ],
  });
  assert.equal(events[4].origin, 'history');
  assert.deepEqual(events[4].messages[0], {
    id: 'H1', chat: PEER, sender: PEER, fromMe: false, ts: TS, kind: 'text', text: 'hello', status: 3,
  });
  assert.ok(store.getRaw(PEER, 'H1'));
});

test('history sync can recover mappings from contacts and chats when lidPnMappings is absent', () => {
  sock.emit('messaging-history.set', {
    chats: [{ id: LID, pnJid: PEER, name: 'From Chat' }],
    contacts: [{ id: PEER2, lid: '22345678901234@lid', phoneNumber: PEER2, notify: 'Second Push' }],
    messages: [],
  });
  assert.deepEqual(out(), [
    { event: 'merge', from: '22345678901234@lid', to: PEER2 },
    { event: 'contacts', contacts: [{ id: PEER2, notify: 'Second Push' }] },
    { event: 'merge', from: LID, to: PEER },
    { event: 'chats', chats: [{ id: PEER, name: 'From Chat' }] },
  ]);
});
