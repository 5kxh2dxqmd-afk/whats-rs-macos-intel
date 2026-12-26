import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, test } from 'node:test';
import type { WASocket } from 'baileys';
import { Store } from '../src/store.ts';
import { WhatsApp } from '../src/wa.ts';
import { body } from '../src/convert.ts';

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
  async groupMetadata(id: string) { return { id, participants: [{ id: PEER }] } }
  async getUsername() { this.user = { ...this.user, username: 'meera' }; return { username: 'meera' } }
  async resyncAppState(names: string[]) {
    this.calls.push(['resync', names, this.keys.critical_unblock_low]);
    this.keys.critical_unblock_low = { version: 8 };
    this.emit('contacts.upsert', [{ id: PEER, name: 'Meera Saved' }]);
  }
  ws = new EventEmitter();
  /** What WhatsApp's server says to each message: its confirmation, an error code, or nothing. */
  server: 'ok' | 'silent' | string = 'ok';
  confirm(id: string, error?: string) { this.ws.emit('CB:ack,class:message', { tag: 'ack', attrs: { id, class: 'message', from: PEER, ...(error ? { error } : {}) } }) }
  async sendMessage(...a: any[]) {
    this.calls.push(['send', ...a]);
    const id = a[2]?.messageId;
    if (id && this.server !== 'silent') this.confirm(id, this.server === 'ok' ? undefined : this.server);
    return { key: {}, messageTimestamp: 1 };
  }
  async chatModify(...a: any[]) { this.calls.push(['modify', ...a]) }
  async fetchBlocklist() { this.emit('blocklist.set', { blocklist: [OTHER] }); return [OTHER] }
  async updateBlockStatus(...a: any[]) { this.calls.push(['block', ...a]) }
  async groupLeave(...a: any[]) { this.calls.push(['leave', ...a]) }
  async createCallLink(type: string) { return `T-${type}` }
  async fetchPrivacySettings() { return { last: 'all', readreceipts: 'none', odd: undefined } }
  /** The answers to a question about ourselves, by its name. */
  asked: Record<string, any> = { status: { tag: 'status', attrs: {}, content: Buffer.from('Busy') } };
  async executeUSyncQuery(q: any) {
    const { name, parser } = q.protocols[0];
    return { list: this.asked[name] ? [{ id: ME, [name]: parser(this.asked[name]) }] : [], sideList: [] };
  }
  async profilePictureUrl(_jid: string, type: string) { this.calls.push(['picture', type]); return undefined }
  async fetchDisappearingDuration() { throw new Error('not now') }
  updateLastSeenPrivacy = async (...a: any[]) => { this.calls.push(['last', ...a]) };
  updateOnlinePrivacy() {} updateProfilePicturePrivacy() {} updateStatusPrivacy() {} updateReadReceiptsPrivacy() {} updateGroupsAddPrivacy() {} updateCallPrivacy() {} updateMessagesPrivacy() {}
  async updateDefaultDisappearingMode(...a: any[]) { this.calls.push(['timer', ...a]) }
  async updateProfileName(...a: any[]) { this.calls.push(['name', ...a]) }
  async updateProfileStatus(...a: any[]) { this.calls.push(['about', ...a]) }
  async removeUsername() { this.calls.push(['noUsername']) }
  async removeProfilePicture(...a: any[]) { this.calls.push(['noPhoto', ...a]) }
  async query(...a: any[]) { this.calls.push(['query', ...a]) }
  async groupCreate(subject: string, people: string[]) { this.calls.push(['group', subject, people]); return { id: '77@g.us', subject, participants: people.map(id => ({ id })) } }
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

test('a message lookup never crosses unrelated chats on an ID collision', async () => {
  receive();
  assert.ok(store.getRaw(PEER, 'M1'));
  assert.equal(store.getRaw(OTHER, 'M1'), undefined);
  await assert.rejects(wa.forward({chat:OTHER, id:'M1', to:ME}), /not found/);
});

test('editing uses the original key and only commits after acceptance', async () => {
  receive();
  await assert.rejects(wa.edit({ chat: PEER, id: 'M1', text: 'other' }), /cannot edit/);
  receive({ key: { remoteJid: PEER, fromMe: true, id: 'mine' } });
  await wa.edit({ chat: PEER, id: 'mine', text: 'corrected' });
  assert.equal(sock.calls.at(-1)[2].edit.id, 'mine');
  assert.deepEqual(drain(), [{ event: 'edit', chat: PEER, id: 'mine', text: 'corrected', mentions: [] }]);
  sock.sendMessage = async () => { throw new Error('rejected') };
  await assert.rejects(wa.edit({ chat: PEER, id: 'mine', text: 'late' }), /rejected/);
  assert.deepEqual(drain(), []);
});

test('a message counts as sent only once the server confirms it', async () => {
  sock.server = 'silent';
  let state = 'waiting';
  const sending = wa.send({ chat: PEER, id: 'A1', text: 'hi' }).then(() => { state = 'sent' });
  await new Promise(r => setTimeout(r, 20));
  sock.confirm('another');
  await new Promise(r => setTimeout(r, 5));
  assert.equal(state, 'waiting', 'written to the socket is not enough');
  sock.confirm('A1');
  await sending;
  assert.equal(state, 'sent');
});

test('a message lost with the connection stays queued, and a refused one fails', async () => {
  sock.server = 'silent';
  // The app keeps a message queued for these words; see `temporary` in engine.rs.
  const lost = assert.rejects(wa.send({ chat: PEER, id: 'A2', text: 'hi' }), /Connection/);
  await new Promise(r => setTimeout(r, 5));
  sock.emit('connection.update', { connection: 'close' });
  await lost;
  wa.confirmWithin = 10;
  await assert.rejects(wa.send({ chat: PEER, id: 'A2', text: 'hi' }), /timed out/);
  wa.confirmWithin = 30_000;
  const proven = wa.send({ chat: PEER, id: 'A2', text: 'hi' });
  await new Promise(r => setTimeout(r, 5));
  sock.emit('message-receipt.update', [{ key: { remoteJid: PEER, id: 'A2', fromMe: true }, receipt: { userJid: PEER, receiptTimestamp: 5 } }]);
  await proven;
  sock.server = '463';
  await assert.rejects(wa.send({ chat: PEER, id: 'A3', text: 'hi' }), e => /refused.*463/.test(String(e)) && !/offline|Connection|[Tt]imed [Oo]ut/.test(String(e)));
});

test('only messages the app queued are reported as waiting', async () => {
  drain();
  await wa.send({ chat: PEER, id: 'Q1', text: 'hi' });
  const own = (id: string) => ({ key: { remoteJid: PEER, id, fromMe: true }, status: 1, messageTimestamp: 5, message: { conversation: 'hi' } });
  sock.emit('messages.upsert', { type: 'append', messages: [own('Q1'), own('forwarded')] });
  assert.deepEqual(drain().find(e => e.event === 'messages').messages.map((m: any) => m.status), [1, 2]);
});

test('only selected current participants receive mention metadata', async () => {
  const message = { chat: '7@g.us', id: 'out', text: '@919800000011 hi' };
  await wa.send(message);
  assert.equal(sock.calls.at(-1)[2].mentions, undefined);
  await wa.send({ ...message, mentions: [PEER, PEER] });
  assert.deepEqual(sock.calls.at(-1)[2].mentions, [PEER]);
  await assert.rejects(wa.send({ ...message, text: '@919800000012', mentions: [OTHER] }), /invalid group/);
});

test('WebP attachments use the sticker transport and GIF messages retain their kind', async () => {
  await wa.sendFile({ chat: PEER, id: 'sticker', path: 'hello.webp' });
  assert.deepEqual(sock.calls.at(-1)[2], { sticker: { url: 'hello.webp' } });
  const videoMessage = { mimetype: 'video/mp4' };
  assert.equal(body({ videoMessage: { ...videoMessage, gifPlayback: true } })?.kind, 'gif');
  assert.equal(body({ videoMessage })?.kind, 'video');
});

test('recordings use PTT, ordinary files remain documents', async () => {
  const file = { chat: PEER, id: 'note', path: 'note.ogg' };
  await wa.sendFile({ ...file, voice: true });
  assert.deepEqual(sock.calls.at(-1)[2], { audio: { url: file.path }, mimetype: 'audio/ogg; codecs=opus', ptt: true });
  await wa.sendFile(file);
  assert.equal(sock.calls.at(-1)[2].document.url, file.path);
});

test('expiry deletes cached content once and queues a durable removal', () => {
  const now = Math.floor(Date.now()/1000);
  const message = { extendedTextMessage: { text: 'temporary', contextInfo: { expiration: 60 } } };
  receive({ message, messageTimestamp: now });
  assert.ok(store.getRaw(PEER, 'M1'));
  assert.equal(store.expire(now + 59, wa.id), false);
  assert.equal(store.expire(now + 60, wa.id), true);
  assert.equal(store.getRaw(PEER, 'M1'), undefined);
  assert.deepEqual(drain(), [{ event: 'delete', chat: PEER, id: 'M1' }]);
  assert.equal(store.expire(now + 61, wa.id), false);
});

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
  assert.deepEqual(drain(), [
    { event: 'mark', chat: PEER, id: 'M1', pinned: true },
    { event: 'messages', origin: 'live', messages: [{ id: 'P1', chat: PEER, sender: PEER, fromMe: false, ts: 6, kind: 'system', text: 'pinned a message.', status: 3 }] },
    { event: 'mark', chat: PEER, id: 'M1', starred: true },
  ]);
  sock.emit('messages.upsert', { messages: [{ key: { remoteJid: PEER, id: 'P2', fromMe: false }, message: { pinInChatMessage: { key: { id: 'M1' }, type: 2 } }, messageTimestamp: 7 }], type: 'notify' });
  assert.deepEqual(drain(), [
    { event: 'mark', chat: PEER, id: 'M1', pinned: false },
    { event: 'messages', origin: 'live', messages: [{ id: 'P2', chat: PEER, sender: PEER, fromMe: false, ts: 7, kind: 'system', text: 'unpinned a message.', status: 3 }] },
  ]);
});

test('mentions keep their raw @user placeholder so the app can show names', () => {
  const lid = '339310807870@lid';
  const message = {
    extendedTextMessage: {
      text: '@339310807870 @919800000011 hello',
      contextInfo: { mentionedJid: [lid, PEER, PEER] },
    },
  };
  const [event] = receive({ message });
  assert.deepEqual(event.messages[0].mentions, [
    { id: lid, user: '339310807870' },
    { id: PEER, user: '919800000011' },
  ]);
  assert.equal(event.messages[0].text, '@339310807870 @919800000011 hello');

  // Older stored messages get their mentions backfilled once on open.
  sock.emit('connection.update', { connection: 'open' });
  return new Promise<void>(resolve => setTimeout(() => {
    const events = drain();
    const recovered = events.find(e => e.event === 'forwarded');
    assert.deepEqual(recovered?.mentions, [{ chat: PEER, id: 'M1', mentions: event.messages[0].mentions }]);
    resolve();
  }, 50));
});

test('a one-to-one message with an empty author belongs to that person', () => {
  const [e] = receive({ key: { remoteJid: PEER, id: 'M1', fromMe: false, participant: '' } });
  assert.equal(e.messages[0].sender, PEER);
});

test('forwarded messages say so, also those stored before', async () => {
  const message = { extendedTextMessage: { text: 'pass it on', contextInfo: { isForwarded: true, forwardingScore: 6, expiration: 86400 } } };
  const messageTimestamp = Math.floor(Date.now()/1000);
  assert.equal(receive({ message, messageTimestamp })[0].messages[0].forwarded, 6);
  assert.equal(receive()[0].messages[0].forwarded, undefined);
  receive({ message, messageTimestamp });
  sock.emit('connection.update', { connection: 'open' });
  await new Promise(r => setTimeout(r, 40));
  const events = drain();
  assert.deepEqual(events.find(e => e.event === 'forwarded').messages, [{ chat: PEER, id: 'M1', count: 6 }]);
  assert.ok(events.some(e => e.event === 'chats' && e.chats[0].disappearing === 86400));
  assert.deepEqual(events.find(e => e.event === 'blocklist').chats, [OTHER]);
  sock.calls = [];
  await wa.send({ chat: PEER, id: 'S1', text: 'yo' });
  assert.equal(sock.calls[0][3].ephemeralExpiration, 86400, 'our messages vanish there too');
});

test('a synced group message without a sender in its key does not stop archiving', async () => {
  const group = '5@g.us';
  sock.emit('messages.upsert', { type: 'append', messages: [{ key: { remoteJid: group, id: 'G1', fromMe: false }, participant: PEER, messageTimestamp: 1_700_000_100, message: { conversation: 'hi' } }] });
  await wa.modify({ chat: group, archived: false });
  const [, mod] = sock.calls.pop()!;
  assert.equal(mod.archive, false);
  assert.equal(mod.lastMessages[0].key.participant, PEER);
});

test('phone reminders and clears survive incremental chat updates', () => {
  for (const unreadCount of [-1, 0]) {
    sock.emit('chats.update', [{ id: PEER, unreadCount }]);
    assert.equal(drain().find(e => e.event === 'chats')?.chats[0].unread, unreadCount);
  }
});

test('manual unread uses the group message range and can be cleared', async () => {
  const chat = '987@g.us';
  await assert.rejects(wa.modify({ chat, markRead: false }), /no messages/);
  sock.emit('messages.upsert', { type: 'append', messages: [{ key: { remoteJid: chat, id: 'U1', fromMe: false }, participant: PEER, messageTimestamp: 1700000100, message: { conversation: 'hi' } }] });
  for (const markRead of [false, true]) {
    await wa.modify({ chat, markRead });
    const [, mod] = sock.calls.pop()!;
    assert.equal(mod.markRead, markRead);
    assert.equal(mod.lastMessages[0].key.participant, PEER);
    assert.equal(mod.lastMessages[0].key.id, 'U1');
  }
});

test('our own account', async () => {
  assert.deepEqual(await wa.account(), { name: 'Me', username: (await sock.getUsername()).username, about: 'Busy', timer: 0, privacy: { last: 'all', readreceipts: 'none' } });
  // The newer kind of About comes first, unless it has run out.
  const since = String(Math.floor(Date.now() / 1000) - 60);
  const text = (lasts: string) => ({ tag: 'text_status', attrs: { text: 'At the beach', ephemeral_duration_sec: lasts, last_update_time: since }, content: [{ tag: 'emoji', attrs: { content: '🏖️' } }] });
  sock.asked.text_status = text('86400');
  assert.equal((await wa.account()).about, '🏖️ At the beach');
  sock.asked.text_status = text('-1');
  assert.equal((await wa.account()).about, '🏖️ At the beach');
  sock.asked.text_status = text('30');
  assert.equal((await wa.account()).about, 'Busy');
  sock.asked.text_status = { tag: 'text_status', attrs: { text: '\u2800', ephemeral_duration_sec: '-1', last_update_time: since } };
  assert.equal((await wa.account()).about, '', 'one that cannot be seen');
  assert.deepEqual(await wa.fullPhoto({ chat: PEER }), { path: null });
  assert.deepEqual(sock.calls.pop(), ['picture', 'image']);
  await wa.setPrivacy({ name: 'last', value: 'none' });
  assert.deepEqual(sock.calls.pop(), ['last', 'none']);
  await assert.rejects(wa.setPrivacy({ name: 'constructor', value: 'x' }));
  await wa.setTimer({ seconds: 86400 });
  assert.deepEqual(sock.calls.pop(), ['timer', 86400]);
  // It applies to chats we start, and only to those.
  const lasts = () => (sock.calls.findLast(c => c[0] === 'send') as any)[3].ephemeralExpiration;
  await wa.send({ chat: PEER, id: 'D1', text: 'old friend' });
  assert.equal(lasts(), undefined);
  await wa.send({ chat: '919877777777@s.whatsapp.net', id: 'D2', text: 'hello', fresh: true });
  assert.equal(lasts(), 86400);
  await wa.send({ chat: '919877777777@s.whatsapp.net', id: 'D3', text: 'again' });
  assert.equal(lasts(), 86400);
  await wa.setProfile({ about: '', username: '' });
  assert.deepEqual(sock.calls.splice(-2), [['about', ''], ['noUsername']]);
  await wa.setPhoto({ path: null });
  assert.equal(sock.calls.pop()[0], 'noPhoto');
  await wa.setPhoto({ path: import.meta.filename });
  const [, iq] = sock.calls.pop()!;
  assert.equal(iq.attrs.xmlns, 'w:profile:picture');
  assert.ok(Buffer.isBuffer(iq.content[0].content));
  assert.deepEqual(await wa.createGroup({ name: 'Trip', people: [PEER] }), { chat: '77@g.us' });
  assert.ok(drain().some((e: any) => e.event === 'chats' && e.chats[0].id === '77@g.us' && e.chats[0].name === 'Trip'));
});

test('whole-chat actions', async () => {
  receive();
  await wa.modify({ chat: PEER, mutedUntil: Number.MAX_SAFE_INTEGER });
  assert.deepEqual(sock.calls.pop(), ['modify', { mute: -1 }, PEER]);
  await wa.disappearing({ chat: PEER, seconds: 604800 });
  assert.deepEqual(sock.calls.pop(), ['send', PEER, { disappearingMessagesInChat: 604800 }]);
  assert.deepEqual(drain(), [{ event: 'chats', chats: [{ id: PEER, disappearing: 604800 }] }]);
  await wa.block({ chat: PEER, blocked: true });
  assert.deepEqual(sock.calls.pop(), ['block', PEER, 'block']);
  assert.deepEqual(drain(), [{ event: 'chats', chats: [{ id: PEER, blocked: true }] }]);
  assert.deepEqual(await wa.callLink({ video: true }), { url: 'https://call.whatsapp.com/video/T-video' });
  await wa.leave({ chat: '1@g.us' });
  assert.deepEqual(sock.calls.pop(), ['leave', '1@g.us']);
  await wa.clear({ chat: PEER });
  const [, mod] = sock.calls.pop();
  assert.equal(mod.clear, true);
  assert.equal(mod.lastMessages[0].key.id, 'M1');
  assert.deepEqual(drain(), [{ event: 'chatCleared', chat: PEER }]);
  assert.equal(store.getRaw(PEER, 'M1'), undefined);
  receive();
  await wa.deleteChat({ chat: PEER });
  assert.equal(sock.calls.pop()[1].delete, true);
  assert.deepEqual(drain(), [{ event: 'chatGone', chat: PEER }]);
});

test('view once messages only say that they came', () => {
  const [gone] = receive({ key: { remoteJid: PEER, id: 'V1', fromMe: false, isViewOnce: true }, message: undefined });
  assert.equal(gone.messages[0].kind, 'viewOnce');
  const picture = { imageMessage: { mimetype: 'image/jpeg', caption: 'secret', viewOnce: true } };
  for (const message of [{ viewOnceMessageV2: { message: picture } }, { ephemeralMessage: { message: { viewOnceMessage: { message: picture } } } }, picture]) {
    const m = receive({ message })[0].messages[0];
    assert.deepEqual([m.kind, m.text, m.media], ['viewOnce', '', undefined]);
  }
});

test('photos sent together name their album', () => {
  const [event] = receive({ key: { remoteJid: PEER, id: 'A1', fromMe: false }, message: { albumMessage: { expectedImageCount: 2 } } });
  assert.deepEqual([event.messages[0].kind, event.messages[0].text], ['album', '']);
  const link = { messageAssociation: { associationType: 1, parentMessageKey: { remoteJid: PEER, id: 'A1' } } };
  const picture = { imageMessage: { mimetype: 'image/jpeg' } };
  for (const message of [{ ...picture, messageContextInfo: link }, { ephemeralMessage: { message: { ...picture, messageContextInfo: link } } }]) {
    assert.equal(receive({ message })[0].messages[0].album, 'A1');
  }
  assert.equal(receive({ message: picture })[0].messages[0].album, undefined);
});

test('pictures bring a small preview and links a card', () => {
  const jpegThumbnail = new Uint8Array([1, 2, 3]);
  const read = (message: object) => receive({ message })[0].messages[0];
  assert.equal(read({ imageMessage: { mimetype: 'image/jpeg', jpegThumbnail } }).thumb, 'AQID');
  assert.equal(read({ viewOnceMessage: { message: { imageMessage: { mimetype: 'image/jpeg', jpegThumbnail } } } }).thumb, undefined);
  const m = read({ extendedTextMessage: { text: 'see https://a.example/b', matchedText: 'https://a.example/b', title: 'A page', description: 'About it', jpegThumbnail } });
  assert.deepEqual([m.link, m.thumb], [{ url: 'https://a.example/b', title: 'A page', text: 'About it' }, 'AQID']);
  assert.equal(read({ extendedTextMessage: { text: 'plain' } }).link, undefined);
});
