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
const GROUP = '120363000000000001@g.us';

class FakeSocket extends EventEmitter {
  user: { id: string; name?: string } = { id: ME, name: 'Me' };
  ev = this;
  ws = new EventEmitter();
  calls: unknown[][] = [];
  getStatus() { return 'open' }
  async destroy() {}
  async sendPresenceUpdate(...a: unknown[]) { this.calls.push(['presence', ...a]) }
  async presenceSubscribe(...a: unknown[]) { this.calls.push(['subscribe', ...a]) }
}

const presenceNode = (from: string, type: 'available' | 'unavailable', extra: Record<string, string> = {}) => ({
  tag: 'presence', attrs: { from, type, ...extra }, content: undefined,
});
const stateNode = (from: string, tag: 'composing' | 'paused' | 'recording', participant?: string) => ({
  tag: 'chatstate', attrs: participant ? { from, participant } : { from }, content: [{ tag, attrs: {} }],
});

let dir: string, store: Store, sock: FakeSocket, wa: WhatsApp, live: any[];
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), 'dak-presence-'));
  store = new Store(join(dir, 'bridge.db'));
  sock = new FakeSocket();
  live = [];
  wa = new WhatsApp(dir, store, e => live.push(e), () => {});
  wa.attach(sock as unknown as WASocket, async () => {});
});
afterEach(async () => {
  await wa.close();
  sock.removeAllListeners();
  sock.ws.removeAllListeners();
  store.close();
  rmSync(dir, { recursive: true, force: true });
});

test('own availability follows focus and is sent to WhatsApp', async () => {
  await wa.presence({ online: true });
  await wa.presence({ online: false });
  assert.deepEqual(sock.calls, [['presence', 'available'], ['presence', 'unavailable']]);
});

test('watching chats subscribes once, skips ourselves and ignores repeats', async () => {
  await wa.watch({ chats: [PEER, PEER, GROUP, ME, ''] });
  await wa.watch({ chats: [PEER, OTHER] });
  assert.deepEqual(sock.calls, [['subscribe', PEER], ['subscribe', GROUP], ['subscribe', OTHER]]);
});

test('a later watch refreshes presence for the same chat', async () => {
  const realNow = Date.now;
  let now = realNow();
  Date.now = () => now;
  try {
    await wa.watch({ chats: [PEER] });
    now += 2_000;
    await wa.watch({ chats: [PEER] });
  } finally {
    Date.now = realNow;
  }
  assert.deepEqual(sock.calls, [['subscribe', PEER], ['subscribe', PEER]]);
});

test('real presence and chatstate stay separate, and a late pause cannot revive an offline contact', () => {
  sock.ws.emit('CB:presence', presenceNode(PEER, 'available'));
  sock.ws.emit('CB:chatstate', stateNode(PEER, 'composing'));
  sock.ws.emit('CB:chatstate', stateNode(PEER, 'paused'));
  sock.ws.emit('CB:presence', presenceNode(PEER, 'unavailable', { last: '123' }));
  sock.ws.emit('CB:presence', presenceNode(PEER, 'unavailable', { last: '123' })); // duplicate
  sock.ws.emit('CB:chatstate', stateNode(PEER, 'paused')); // delayed after they went offline

  sock.ws.emit('CB:presence', presenceNode(GROUP, 'available', { participant: PEER }));
  sock.ws.emit('CB:chatstate', stateNode(GROUP, 'recording', PEER));
  sock.ws.emit('CB:chatstate', stateNode(GROUP, 'composing', ME)); // our own state is ignored
  sock.ws.emit('CB:chatstate', stateNode(GROUP, 'paused', PEER));

  assert.deepEqual(live, [
    { event: 'presence', chat: PEER, online: true, typing: false },
    { event: 'presence', chat: PEER, online: true, typing: true },
    { event: 'presence', chat: PEER, online: true, typing: false },
    { event: 'presence', chat: PEER, online: false, typing: false, lastSeen: 123 },
    { event: 'presence', chat: GROUP, online: true, typing: false },
    { event: 'presence', chat: GROUP, online: true, typing: true, participant: PEER, recording: true },
    { event: 'presence', chat: GROUP, online: true, typing: false },
  ]);
});

test('typing heartbeats extend the indicator; audio and privacy changes are explicit', () => {
  sock.ws.emit('CB:presence', { tag: 'presence', attrs: { from: PEER } });
  assert.equal(live.at(-1).online, true);
  sock.ws.emit('CB:chatstate', stateNode(PEER, 'composing'));
  sock.ws.emit('CB:chatstate', stateNode(PEER, 'composing'));
  assert.equal(live.filter(p => p.typing).length, 2);
  sock.ws.emit('CB:chatstate', { attrs: { from: PEER }, content: [{tag:'composing',attrs:{media:'audio'}}] });
  assert.equal(live.at(-1).recording, true);
  sock.ws.emit('CB:presence', presenceNode(PEER, 'unavailable', { last: '123' }));
  sock.ws.emit('CB:presence', presenceNode(PEER, 'unavailable', { last: 'deny' }));
  assert.equal(live.at(-1).lastSeen, 0);
  assert.equal(live.at(-1).typing, false);
});

test('typing without a real presence update never pretends the contact is online', () => {
  sock.ws.emit('CB:chatstate', stateNode(PEER, 'composing'));
  sock.ws.emit('CB:chatstate', stateNode(PEER, 'paused'));
  assert.deepEqual(live, [
    { event: 'presence', chat: PEER, online: false, typing: true },
    { event: 'presence', chat: PEER, online: false, typing: false },
  ]);
  live.length = 0;
  sock.ws.emit('CB:chatstate', stateNode(PEER, 'paused')); // already paused, nothing to send
  assert.deepEqual(live, []);
});
