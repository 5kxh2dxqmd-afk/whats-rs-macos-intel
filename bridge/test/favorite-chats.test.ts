import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { test } from 'node:test';
import type { WASocket } from 'baileys';
import type { LiveEvent } from '../src/protocol.ts';
import { Store } from '../src/store.ts';
import { WhatsApp } from '../src/wa.ts';

const ACCOUNT = '15550000000@s.whatsapp.net';
const OTHER = '15550000009@s.whatsapp.net';
const CONTACT = '15550000001@s.whatsapp.net';
const LID = '100000001@lid';
const GROUP = '120363000000000001@g.us';

function fakeSocket(account = ACCOUNT) {
  const ev = Object.assign(new EventEmitter(), { isBuffering: (): boolean => false });
  return {
    ev,
    ws: new EventEmitter(),
    user: { id: account, name: 'Fixture', username: 'fixture' },
    getStatus: () => 'open',
    setFavorites: async (ids: readonly string[]) => { ev.emit('favorites.update', { ids }); },
    fetchBlocklist: async () => [],
    groupFetchAllParticipating: async () => ({}),
    authState: { keys: { set: async () => {}, get: async () => ({}) } },
    resyncAppState: async () => {},
    destroy: async () => {},
  };
}

test('favorite edits preserve the complete ordered list and remove all aliases of the target', async () => {
  const store = new Store(':memory:');
  const events: LiveEvent[] = [];
  const wa = new WhatsApp('.', store, event => events.push(event), () => {});
  const sock = fakeSocket();
  const writes: string[][] = [];
  sock.setFavorites = async ids => {
    writes.push([...ids]);
    sock.ev.emit('favorites.update', { ids });
  };
  try {
    wa.attach(sock as unknown as WASocket, async () => {});
    sock.ev.emit('connection.update', { connection: 'open' });
    assert.ok(events.some(event => event.event === 'favoriteChatsAvailable' && !event.available));
    await assert.rejects(wa.setChatFavorite({ account: ACCOUNT, chat: CONTACT, favorite: true }), /refresh the list/);
    sock.ev.emit('lid-mapping.update', { lid: LID, pn: CONTACT });
    sock.ev.emit('favorites.update', { ids: [GROUP, LID] });
    assert.ok(events.some(event => event.event === 'favoriteChatsAvailable' && event.available));
    await wa.setChatFavorite({ account: ACCOUNT, chat: CONTACT, favorite: true });
    await wa.setChatFavorite({ account: ACCOUNT, chat: CONTACT, favorite: false });
    await wa.setChatFavorite({ account: ACCOUNT, chat: GROUP, favorite: false });
    await wa.setChatFavorite({ account: ACCOUNT, chat: CONTACT, favorite: true });
    assert.deepEqual(writes, [[GROUP], [], [CONTACT]]);
    assert.deepEqual(store.pending(0).flatMap(event => event.event === 'favoriteChats' ? [event.ids] : []),
      [[GROUP, LID], [GROUP], [], [CONTACT]]);
  } finally {
    await wa.close();
    store.close();
  }
});

test('waits for the event buffer and keeps the next write disabled until the delayed snapshot arrives', async () => {
  const store = new Store(':memory:');
  const wa = new WhatsApp('.', store, () => {}, () => {});
  const sock = fakeSocket();
  const params = { account: ACCOUNT, chat: CONTACT, favorite: true };
  const writes: string[][] = [];
  sock.setFavorites = async ids => { writes.push([...ids]); };
  try {
    wa.attach(sock as unknown as WASocket, async () => {});
    sock.ev.emit('favorites.update', { ids: [] });
    sock.ev.isBuffering = () => true;
    await assert.rejects(wa.setChatFavorite(params), /finish syncing/);
    assert.deepEqual(writes, []);

    sock.ev.isBuffering = () => false;
    sock.ev.emit('favorites.update', { ids: [GROUP] });
    await wa.setChatFavorite(params);
    await assert.rejects(wa.setChatFavorite(params), /refresh the list/);
    assert.deepEqual(writes, [[GROUP, CONTACT]]);
    sock.ev.emit('favorites.update', { ids: [GROUP, CONTACT] });
    assert.deepEqual(store.chatFavorites(ACCOUNT), [GROUP, CONTACT]);
  } finally {
    await wa.close();
    store.close();
  }
});

test('stale, malformed and foreign snapshots cannot authorize a replacement', async () => {
  const store = new Store(':memory:');
  const wa = new WhatsApp('.', store, () => {}, () => {});
  const sock = fakeSocket();
  try {
    wa.attach(sock as unknown as WASocket, async () => {});
    sock.ev.emit('favorites.update', { ids: [GROUP] });
    sock.ev.emit('favorites.update', { ids: [CONTACT, 'status@broadcast'] });
    assert.equal(store.chatFavorites(ACCOUNT), undefined);
    assert.deepEqual(store.pending(0).flatMap(event => event.event === 'favoriteChats' ? [event.ids] : []), [[GROUP]]);
    sock.ev.emit('favorites.update', { ids: [GROUP] });
    const other = fakeSocket(OTHER);
    wa.attach(other as unknown as WASocket, async () => {});
    sock.ev.emit('favorites.update', { ids: [] });
    assert.deepEqual(store.chatFavorites(ACCOUNT), [GROUP]);
    assert.equal(store.chatFavorites(OTHER), undefined);
    await assert.rejects(wa.setChatFavorite({ account: ACCOUNT, chat: CONTACT, favorite: true }), /verify/);
    await assert.rejects(wa.setChatFavorite({ account: OTHER, chat: CONTACT, favorite: true }), /refresh the list/);
    const pinned: Partial<typeof sock> = fakeSocket();
    delete pinned.setFavorites;
    wa.attach(pinned as unknown as WASocket, async () => {});
    assert.equal(store.chatFavorites(ACCOUNT), undefined);
    await assert.rejects(wa.setChatFavorite({ account: ACCOUNT, chat: CONTACT, favorite: true }), /unavailable/);
  } finally {
    await wa.close();
    store.close();
  }
});

test('an upstream conflict requires the new list, and an uncertain write does not reuse its base', async () => {
  const store = new Store(':memory:');
  const wa = new WhatsApp('.', store, () => {}, () => {});
  const sock = fakeSocket();
  const params = { account: ACCOUNT, chat: CONTACT, favorite: true };
  try {
    wa.attach(sock as unknown as WASocket, async () => {});
    sock.ev.emit('favorites.update', { ids: [] });
    sock.setFavorites = async () => {
      sock.ev.emit('favorites.update', { ids: [GROUP] });
      throw Object.assign(new Error('conflict'), { output: { statusCode: 409 } });
    };
    await assert.rejects(wa.setChatFavorite(params), /updated list/);
    assert.deepEqual(store.chatFavorites(ACCOUNT), [GROUP]);

    sock.setFavorites = async ids => {
      assert.deepEqual(ids, [GROUP, CONTACT]);
      await assert.rejects(wa.setChatFavorite(params), /temporarily unavailable/);
      // A different snapshot arrived, but there is no confirmation of this write.
      sock.ev.emit('favorites.update', { ids: [LID] });
      throw new Error('offline');
    };
    await assert.rejects(wa.setChatFavorite(params), /offline/);
    await assert.rejects(wa.setChatFavorite(params), /refresh the list/);
  } finally {
    await wa.close();
    store.close();
  }
});

test('acknowledging the outbox and a clean restart keep the account snapshot; an interrupted restart invalidates it', () => {
  const store = new Store(':memory:');
  try {
    store.beginFavoriteSession();
    store.saveChatFavorites(ACCOUNT, [GROUP, LID]);
    store.saveChatFavorites(OTHER, []);
    for (const event of store.pending(0)) store.ack(event.seq);
    store.endFavoriteSession();
    store.beginFavoriteSession();
    assert.deepEqual(store.chatFavorites(ACCOUNT), [GROUP, LID]);
    assert.deepEqual(store.chatFavorites(OTHER), []);
    store.beginFavoriteSession();
    assert.equal(store.chatFavorites(ACCOUNT), undefined);
    assert.equal(store.chatFavorites(OTHER), undefined);
    store.wipe();
    assert.equal(store.hasFavoriteSnapshots(), false);
  } finally {
    store.close();
  }
});
