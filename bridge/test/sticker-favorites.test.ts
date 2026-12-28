import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { proto } from 'baileys';
import type { WASocket } from 'baileys';
import { stickerFavoritePatch } from '../src/sticker-favorites.ts';
import { Store } from '../src/store.ts';
import { WhatsApp } from '../src/wa.ts';

const CHAT = '919800000011@s.whatsapp.net';
const OTHER = '919800000012@s.whatsapp.net';
const LID = '110000000011@lid';

function fixtureSticker(hashBytes = Buffer.alloc(32, 7)) {
  return {
    fileSha256: hashBytes,
    fileEncSha256: Buffer.alloc(32, 2),
    mediaKey: Buffer.alloc(32, 1),
    directPath: '/v/t62.7118-24/fixture-sticker',
    fileLength: 1024,
    mimetype: 'image/webp',
    width: 512,
    height: 256,
  };
}

function hashedSticker() {
  const bytes = Buffer.alloc(32, 0xab);
  return { bytes, hash: bytes.toString('hex') };
}

function fakeSocket() {
  const ev = Object.assign(new EventEmitter(), { isBuffering: (): boolean => false });
  const patches: any[] = [];
  const sock = {
    ev,
    ws: new EventEmitter(),
    user: { id: '919800000009@s.whatsapp.net', name: 'Fixture', username: 'fixture' },
    getStatus: () => 'open',
    patches,
    appPatch: async (patch: any) => { patches.push(patch); },
    authState: { creds: { me: { id: '919800000009@s.whatsapp.net' } }, keys: { set: async () => {}, get: async () => ({}) } },
    groupFetchAllParticipating: async () => ({}),
    fetchBlocklist: async () => [],
    resyncAppState: async () => {},
    logout: async () => {},
    destroy: async () => {},
  };
  return sock;
}

function setup() {
  const store = new Store(':memory:');
  const events: any[] = [];
  const sock = fakeSocket();
  const wa = new WhatsApp('.', store, event => events.push(event), () => {});
  wa.attach(sock as unknown as WASocket, async () => {});
  return { store, events, sock, wa };
}

function receiveSticker(sock: ReturnType<typeof fakeSocket>, id = 'S1', chat = CHAT, message: any = { stickerMessage: fixtureSticker() }, extra: Record<string, unknown> = {}) {
  sock.ev.emit('messages.upsert', {
    type: 'notify',
    messages: [{
      key: { remoteJid: chat, id, fromMe: false },
      message,
      messageTimestamp: Math.floor(Date.now() / 1000),
      ...extra,
    }],
  });
}

test('favoriteSticker patches carry the verified content hash and no caller-supplied URL', () => {
  const { bytes, hash } = hashedSticker();
  const sticker = fixtureSticker(bytes);
  const patch = stickerFavoritePatch(sticker, hash, true, 123456);
  assert.equal(patch.type, 'regular_low');
  assert.equal(patch.apiVersion, 7);
  assert.equal(patch.operation, proto.SyncdMutation.SyncdOperation.SET);
  assert.deepEqual(patch.index, ['favoriteSticker', bytes.toString('base64')]);
  assert.equal(patch.syncAction.timestamp, 123456);
  assert.deepEqual(patch.syncAction.stickerAction, {
    isFavorite: true,
    directPath: sticker.directPath,
    fileEncSha256: sticker.fileEncSha256,
    mediaKey: sticker.mediaKey,
    fileLength: 1024,
    mimetype: 'image/webp',
    width: 512,
    height: 256,
  });
  // Proto Long-like lengths are accepted, as are array-backed byte fields.
  const longPatch = stickerFavoritePatch({
    ...sticker,
    fileLength: { toNumber: () => 42 },
    mediaKey: [...sticker.mediaKey],
    fileEncSha256: [...sticker.fileEncSha256],
    width: undefined,
    height: 0,
  } as any, hash, true, 9);
  const longAction = longPatch.syncAction.stickerAction!;
  assert.equal(longAction.fileLength, 42);
  assert.equal(Buffer.compare(Buffer.from(longAction.mediaKey!), sticker.mediaKey), 0);
  assert.equal('width' in longAction, false);
  assert.equal('height' in longAction, false);
  assert.equal(JSON.stringify(patch).includes('http'), false, 'the patch never invents a media URL');
});

test('removing a favorite only needs the verified content digest and carries no media references', () => {
  const { bytes, hash } = hashedSticker();
  const patch = stickerFavoritePatch({ fileSha256: bytes, mimetype: 'image/webp' }, hash, false, 77);
  assert.deepEqual(patch.syncAction, { timestamp: 77, stickerAction: { isFavorite: false } });
  assert.deepEqual(patch.index, ['favoriteSticker', bytes.toString('base64')]);
});

test('unsupported sticker sources and media are rejected without emitting a patch', () => {
  const { bytes, hash } = hashedSticker();
  const base = fixtureSticker(bytes);
  assert.throws(() => stickerFavoritePatch(base, hash, 'yes' as any), /unsupported sticker favorite source/);
  for (const invalid of [
    { ...base, fileSha256: Buffer.alloc(31) },
    { ...base, fileSha256: Buffer.alloc(32, 8) },
    { ...base, fileSha256: 'not bytes' as any },
  ]) {
    assert.throws(() => stickerFavoritePatch(invalid, hash, true), /unsupported sticker favorite source/);
  }
  assert.throws(() => stickerFavoritePatch(base, hash.toUpperCase(), true), /unsupported sticker favorite source/);
  assert.throws(() => stickerFavoritePatch(base, '0'.repeat(64), true), /unsupported sticker favorite source/);
  for (const invalid of [
    { ...base, isLottie: true },
    { ...base, isAvatar: true },
    { ...base, mimetype: 'image/png' },
    { ...base, mimetype: 7 as any },
  ]) {
    assert.throws(() => stickerFavoritePatch(invalid, hash, true), /unsupported sticker favorite source/);
  }
  for (const invalid of [
    { ...base, directPath: undefined },
    { ...base, directPath: 'https://example.invalid/sticker.webp' },
    { ...base, directPath: '//example.invalid/sticker.webp' },
    { ...base, directPath: '/bad path' },
    { ...base, directPath: '/bad\\path' },
    { ...base, directPath: '/bad#path' },
    { ...base, directPath: `/${'a'.repeat(4096)}` },
    { ...base, fileLength: 0 },
    { ...base, fileLength: 1024 * 1024 + 1 },
    { ...base, fileLength: '1024' as any },
    { ...base, fileLength: {} as any },
    { ...base, mediaKey: Buffer.alloc(31) },
    { ...base, fileEncSha256: Buffer.alloc(33) },
    { ...base, mediaKey: 'not bytes' as any },
    { ...base, width: -1 },
    { ...base, width: 1.5 },
    { ...base, height: 0x1_0000_0000 },
  ]) {
    assert.throws(() => stickerFavoritePatch(invalid, hash, true), /unsupported sticker favorite media/);
  }
});

test('the RPC patches an existing original sticker and rejects missing, expired, locked or changed sources', async () => {
  const { store, sock, wa } = setup();
  const { bytes, hash } = hashedSticker();
  try {
    receiveSticker(sock, 'S1', CHAT, { stickerMessage: fixtureSticker(bytes) });
    assert.deepEqual(await wa.stickerFavorite({ chat: CHAT, id: 'S1', hash, favorite: true }), null);
    assert.equal(sock.patches.length, 1);
    assert.equal(sock.patches[0].index[1], bytes.toString('base64'));
    assert.equal(sock.patches[0].syncAction.stickerAction.isFavorite, true);
    assert.deepEqual(await wa.stickerFavorite({ chat: CHAT, id: 'S1', hash, favorite: false }), null);
    assert.deepEqual(sock.patches[1].syncAction.stickerAction, { isFavorite: false });

    await assert.rejects(wa.stickerFavorite({ chat: CHAT, id: 'S1', hash: '0'.repeat(64), favorite: true }), /unsupported sticker favorite source/);
    await assert.rejects(wa.stickerFavorite({ chat: OTHER, id: 'S1', hash, favorite: true }), /unsupported sticker favorite source/);
    await assert.rejects(wa.stickerFavorite({ chat: CHAT, id: 'missing', hash, favorite: true }), /unsupported sticker favorite source/);
    assert.equal(sock.patches.length, 2);

    receiveSticker(sock, 'EXP', CHAT, { stickerMessage: fixtureSticker(bytes) });
    store.scheduleExpiry(CHAT, 'EXP', 1);
    await assert.rejects(wa.stickerFavorite({ chat: CHAT, id: 'EXP', hash, favorite: true }), /unsupported sticker favorite source/);
    receiveSticker(sock, 'BLOCK', CHAT, { stickerMessage: fixtureSticker(bytes) });
    store.blockQuote(CHAT, 'BLOCK');
    await assert.rejects(wa.stickerFavorite({ chat: CHAT, id: 'BLOCK', hash, favorite: true }), /unsupported sticker favorite source/);
    receiveSticker(sock, 'LOCK', CHAT, { stickerMessage: fixtureSticker(bytes) });
    store.rememberChatLock(CHAT);
    await assert.rejects(wa.stickerFavorite({ chat: CHAT, id: 'LOCK', hash, favorite: true }), /unsupported sticker favorite source/);
    assert.equal(sock.patches.length, 2);
  } finally {
    await wa.close();
    store.close();
  }
});

test('the RPC refuses disappearing stickers, unsupported sources, and a missing appPatch', async () => {
  const { store, sock, wa } = setup();
  const { bytes, hash } = hashedSticker();
  try {
    receiveSticker(sock, 'TEMP', CHAT, { stickerMessage: fixtureSticker(bytes) });
    store.setExpiry(CHAT, 60);
    await assert.rejects(wa.stickerFavorite({ chat: CHAT, id: 'TEMP', hash, favorite: true }), /unsupported sticker favorite source/);
    store.setExpiry(CHAT, 0);
    receiveSticker(sock, 'VIEW', CHAT, { stickerMessage: fixtureSticker(bytes) }, { key: { remoteJid: CHAT, id: 'VIEW', fromMe: false, isViewOnce: true } });
    await assert.rejects(wa.stickerFavorite({ chat: CHAT, id: 'VIEW', hash, favorite: true }), /unsupported sticker favorite source/);
    receiveSticker(sock, 'LOTTIE', CHAT, { stickerMessage: { ...fixtureSticker(bytes), isLottie: true } });
    await assert.rejects(wa.stickerFavorite({ chat: CHAT, id: 'LOTTIE', hash, favorite: true }), /unsupported sticker favorite source/);
    assert.equal(sock.patches.length, 0);

    const unsupported = fakeSocket();
    delete (unsupported as { appPatch?: unknown }).appPatch;
    wa.attach(unsupported as unknown as WASocket, async () => {});
    receiveSticker(unsupported, 'S1', CHAT, { stickerMessage: fixtureSticker(bytes) });
    await assert.rejects(wa.stickerFavorite({ chat: CHAT, id: 'S1', hash, favorite: true }), /sync is unavailable/);
  } finally {
    await wa.close();
    store.close();
  }
});

test('the RPC does not report success after a refused patch or a replaced connection', async () => {
  const { store, sock, wa } = setup();
  const { bytes, hash } = hashedSticker();
  try {
    receiveSticker(sock, 'S1', CHAT, { stickerMessage: fixtureSticker(bytes) });
    sock.appPatch = async () => { throw new Error('server refused'); };
    await assert.rejects(wa.stickerFavorite({ chat: CHAT, id: 'S1', hash, favorite: true }), /did not confirm the sticker favorite change/);

    let release!: () => void;
    const gate = new Promise<void>(resolve => { release = resolve; });
    let started!: () => void;
    const began = new Promise<void>(resolve => { started = resolve; });
    sock.appPatch = async () => { started(); await gate; };
    const pending = wa.stickerFavorite({ chat: CHAT, id: 'S1', hash, favorite: true });
    await began;
    const replacement = fakeSocket();
    wa.attach(replacement as unknown as WASocket, async () => {});
    release();
    await assert.rejects(pending, /sticker favorite connection changed/);
  } finally {
    await wa.close();
    store.close();
  }
});

test('the RPC resolves a privacy-id alias only within its canonical chat', async () => {
  const { store, sock, wa } = setup();
  const { bytes, hash } = hashedSticker();
  try {
    sock.ev.emit('lid-mapping.update', { lid: LID, pn: CHAT });
    receiveSticker(sock, 'ALIAS', LID, { stickerMessage: fixtureSticker(bytes) }, { key: { remoteJid: LID, id: 'ALIAS', fromMe: false, remoteJidAlt: CHAT } });
    assert.deepEqual(await wa.stickerFavorite({ chat: LID, id: 'ALIAS', hash, favorite: true }), null);
    assert.deepEqual(await wa.stickerFavorite({ chat: CHAT, id: 'ALIAS', hash, favorite: false }), null);
    assert.equal(sock.patches.length, 2);
    await assert.rejects(wa.stickerFavorite({ chat: OTHER, id: 'ALIAS', hash, favorite: true }), /unsupported sticker favorite source/);
  } finally {
    await wa.close();
    store.close();
  }
});

test('candidate sticker sync events emit validated account-scoped hex hashes', async () => {
  const { store, events, sock, wa } = setup();
  const { bytes, hash } = hashedSticker();
  const fileSha256 = bytes.toString('base64');
  const account = '919800000009@s.whatsapp.net';
  try {
    sock.ev.emit('stickers.favorite', {
      fileSha256, isFavorite: true, sticker: { isFavorite: true, directPath: '/v/fixture' },
    });
    assert.deepEqual(events, [{ event: 'stickerFavorite', account, hash, favorite: true }]);
    events.length = 0;

    sock.ev.emit('stickers.remove-recent', { fileSha256, lastStickerSentTs: 1700000000 });
    assert.deepEqual(events, [{ event: 'stickerRecentRemoved', account, hash, lastStickerSentTs: 1700000000 }]);
    events.length = 0;

    sock.ev.emit('stickers.remove-recent', { fileSha256 });
    assert.deepEqual(events, [{ event: 'stickerRecentRemoved', account, hash }]);
  } finally {
    await wa.close();
    store.close();
  }
});

test('candidate sticker sync rejects malformed shapes and accepts minimal candidates', async () => {
  const { store, events, sock, wa } = setup();
  const { bytes, hash } = hashedSticker();
  const fileSha256 = bytes.toString('base64');
  const account = '919800000009@s.whatsapp.net';
  const badFavorite = [
    null, {}, { fileSha256, isFavorite: 'true', sticker: {} },
    { fileSha256, isFavorite: true }, { fileSha256: 'bad', isFavorite: true, sticker: {} },
    { fileSha256: Buffer.alloc(31).toString('base64'), isFavorite: true, sticker: {} },
    { fileSha256, isFavorite: true, sticker: null },
    { fileSha256, isFavorite: true, sticker: { isFavorite: false } },
    { fileSha256, isFavorite: true, sticker: {}, extra: true },
  ];
  const badRecent = [
    null, {}, { fileSha256: 'bad' },
    { fileSha256, lastStickerSentTs: '1' },
    { fileSha256, lastStickerSentTs: NaN },
    { fileSha256, lastStickerSentTs: Infinity },
    { fileSha256, lastStickerSentTs: -1 },
    { fileSha256, lastStickerSentTs: 1.5 },
    { fileSha256, lastStickerSentTs: null },
    { fileSha256, extra: true },
  ];
  try {
    for (const value of badFavorite) sock.ev.emit('stickers.favorite', value);
    for (const value of badRecent) sock.ev.emit('stickers.remove-recent', value);
    assert.deepEqual(events, []);

    sock.ev.emit('stickers.favorite', { fileSha256, isFavorite: false, sticker: {} });
    assert.deepEqual(events, [{ event: 'stickerFavorite', account, hash, favorite: false }]);
    events.length = 0;
    sock.ev.emit('stickers.remove-recent', { fileSha256, lastStickerSentTs: undefined });
    assert.deepEqual(events, [{ event: 'stickerRecentRemoved', account, hash }]);
  } finally {
    await wa.close();
    store.close();
  }
});

test('candidate sticker sync ignores replaced, logged-out and closed sockets', async () => {
  const dir = mkdtempSync(join(tmpdir(), 'dak-sticker-sync-'));
  const store = new Store(':memory:');
  const events: any[] = [];
  const first = fakeSocket();
  const second = fakeSocket();
  const wa = new WhatsApp(dir, store, event => events.push(event), () => {});
  const { bytes, hash } = hashedSticker();
  const payload = { fileSha256: bytes.toString('base64'), isFavorite: true, sticker: {} };
  try {
    wa.attach(first as unknown as WASocket, async () => {});
    wa.attach(second as unknown as WASocket, async () => {});
    first.ev.emit('stickers.favorite', payload);
    assert.deepEqual(events, []);
    second.ev.emit('stickers.favorite', payload);
    assert.equal(events.length, 1);
    assert.equal((events[0] as { hash?: string }).hash, hash);

    await wa.logout();
    events.length = 0;
    second.ev.emit('stickers.favorite', payload);
    second.ev.emit('stickers.remove-recent', { fileSha256: payload.fileSha256 });
    assert.deepEqual(events, []);
  } finally {
    await wa.close();
    store.close();
    rmSync(dir, { recursive: true, force: true });
  }
});
