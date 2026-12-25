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
const PEER = '919800000011@s.whatsapp.net';
const OTHER = '919800000012@s.whatsapp.net';

class FakeSocket extends EventEmitter {
  user: { id: string; name?: string; username?: string } = { id: ME, name: 'Me' };
  keys: Record<string, unknown> = { critical_unblock_low: { version: 7 } };
  authState = {
    creds: { me: { id: ME } },
    keys: {
      get: async () => ({ ...this.keys }),
      set: async (d: any) => { Object.assign(this.keys, d['app-state-sync-version']) },
    },
  };
  ev = this;
  calls: any[] = [];
  getStatus() { return 'open' }
  async destroy() {}
  async groupFetchAllParticipating() { return {} }
  async getUsername() { this.user = { ...this.user, username: 'meera' }; return { username: 'meera' } }
  async resyncAppState(names: string[]) {
    this.calls.push(['resync', names, this.keys.critical_unblock_low]);
    this.keys.critical_unblock_low = { version: 8 };
    this.emit('contacts.upsert', [{ id: PEER, name: 'Meera Saved' }]);
  }
  async sendMessage(...a: any[]) { this.calls.push(['send', ...a]); return { key: {}, messageTimestamp: 1 } }
  async chatModify(...a: any[]) { this.calls.push(['modify', ...a]) }
}

let dir: string, store: Store, sock: FakeSocket, wa: WhatsApp, live: any[];
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), 'dak-actions-'));
  store = new Store(join(dir, 'bridge.db'));
  sock = new FakeSocket();
  live = [];
  wa = new WhatsApp(dir, store, e => live.push(e), () => {});
  wa.attach(sock as unknown as WASocket, async () => {});
});
afterEach(async () => { await wa.close(); store.close(); rmSync(dir, { recursive: true, force: true }) });

const drain = () => {
  const page = store.pending(0);
  if (page.length) store.ack(page[page.length - 1]!.seq);
  return page.map(({ seq, ...e }) => e as any);
};
const receive = (extra: object = {}) => {
  sock.emit('messages.upsert', { messages: [{ key: { remoteJid: PEER, id: 'M1', fromMe: false }, message: { conversation: 'hello' }, messageTimestamp: 5, ...extra }], type: 'notify' });
  return drain();
};

test('a masked number never becomes a name', () => {
  sock.emit('contacts.upsert', [{ id: PEER, name: '+91∙∙∙∙∙∙∙∙18' }, { id: OTHER, name: '+91 98∙∙∙∙∙∙18', notify: 'Bea' }]);
  assert.deepEqual(drain(), [{ event: 'contacts', contacts: [{ id: OTHER, notify: 'Bea' }] }]);
});

test('opening reads the saved names again once, and learns our username', async () => {
  receive({ verifiedBizName: 'Pizza Shop' });
  sock.emit('connection.update', { connection: 'open' });
  await new Promise(r => setTimeout(r, 30));
  assert.deepEqual(sock.calls, [['resync', ['critical_unblock_low'], null]]);
  const events = drain();
  assert.ok(events.some(e => e.event === 'contacts' && e.contacts[0].name === 'Meera Saved'));
  assert.ok(events.some(e => e.event === 'chats' && e.chats[0].name === 'Pizza Shop'));
  assert.equal(live.at(-1).user.username, 'meera');
  sock.emit('connection.update', { connection: 'open' });
  await new Promise(r => setTimeout(r, 30));
  assert.equal(sock.calls.length, 1);
});

test('forward, star, pin and remove reach WhatsApp and report back', async () => {
  receive();
  await wa.forward({ chat: PEER, id: 'M1', to: OTHER });
  assert.equal(sock.calls[0][1], OTHER);
  assert.equal(sock.calls[0][2].forward.key.id, 'M1');
  await wa.star({ chat: PEER, id: 'M1', starred: true });
  assert.deepEqual(sock.calls[1][1], { star: { messages: [{ id: 'M1', fromMe: false }], star: true } });
  await wa.pin({ chat: PEER, id: 'M1', pinned: true });
  assert.equal(sock.calls[2][2].type, 1);
  await wa.pin({ chat: PEER, id: 'M1', pinned: false });
  assert.equal(sock.calls[3][2].type, 2);
  await wa.remove({ chat: PEER, id: 'M1', everyone: false });
  assert.equal(sock.calls[4][1].deleteForMe.timestamp, 5);
  await wa.remove({ chat: PEER, id: 'M1', everyone: true });
  assert.equal(sock.calls[5][2].delete.id, 'M1');
  assert.deepEqual(drain(), [
    { event: 'mark', chat: PEER, id: 'M1', starred: true },
    { event: 'mark', chat: PEER, id: 'M1', pinned: true },
    { event: 'mark', chat: PEER, id: 'M1', pinned: false },
    { event: 'mark', chat: PEER, id: 'M1', gone: true },
    { event: 'delete', chat: PEER, id: 'M1' },
  ]);
  await assert.rejects(wa.star({ chat: PEER, id: 'nope', starred: true }), /not found/);
});

test('pins and stars made on the phone are followed', () => {
  receive();
  sock.emit('messages.upsert', { messages: [{ key: { remoteJid: PEER, id: 'P1', fromMe: false }, message: { pinInChatMessage: { key: { id: 'M1' }, type: 1 } }, messageTimestamp: 6 }], type: 'notify' });
  sock.emit('messages.update', [{ key: { remoteJid: PEER, id: 'M1' }, update: { starred: true } }]);
  assert.deepEqual(drain(), [{ event: 'mark', chat: PEER, id: 'M1', pinned: true }, { event: 'mark', chat: PEER, id: 'M1', starred: true }]);
});
