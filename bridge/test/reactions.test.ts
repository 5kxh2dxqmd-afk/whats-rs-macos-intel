import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, test } from 'node:test';
import type { WASocket } from 'baileys';
import type { proto } from 'baileys';
import { Store } from '../src/store.ts';
import { WhatsApp } from '../src/wa.ts';

const ME = '919800000009@s.whatsapp.net';
const ME_LID = '90000000000009@lid';
const PEER = '919800000001@s.whatsapp.net';
const PEER_LID = '12345678901234@lid';
const OTHER = '919800000002@s.whatsapp.net';
const OTHER_LID = '12345678901235@lid';
const GROUP = '120363000000000001@g.us';
const TS = 1_700_000_000;

class FakeSocket extends EventEmitter {
  status = 'open';
  user: { id: string; lid?: string; name?: string } | undefined = { id: ME, name: 'Me' };
  authState: { creds: { me: { id: string; lid?: string } } } = { creds: { me: { id: ME } } };
  ev = this;
  sent: { chat: string; content: any }[] = [];
  sendResult: any = { key: { remoteJid: PEER, id: 'own-reaction', fromMe: true }, messageTimestamp: TS };
  sendError: Error | undefined;

  getStatus() { return this.status; }

  async sendMessage(chat: string, content: any) {
    if (this.sendError) throw this.sendError;
    this.sent.push({ chat, content });
    return this.sendResult;
  }

  async destroy() {}
}

let dir: string, store: Store, sock: FakeSocket, wa: WhatsApp;

beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), 'dak-reactions-'));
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
const reactions = () => out().filter(e => e.event === 'reaction');
const msg = (id: string, message: proto.IMessage, extra: Record<string, unknown> = {}) => ({
  key: { remoteJid: PEER, id, fromMe: false },
  message,
  messageTimestamp: TS,
  pushName: 'Meera',
  ...extra,
});
const receive = (m: any, type: 'notify' | 'append' = 'notify') => sock.emit('messages.upsert', { messages: [m], type });
const react = (hash: any) => sock.emit('messages.reaction', [hash]);

test('live reactions add, replace, remove, and do not repeat identical state', () => {
  const key = { remoteJid: PEER, id: 'M1', fromMe: true };
  const sender = { remoteJid: PEER, fromMe: false, id: 'R1' };
  react({ key, reaction: { key: sender, text: '❤️', senderTimestampMs: 1 } });
  react({ key, reaction: { key: sender, text: '❤️', senderTimestampMs: 2 } });
  react({ key, reaction: { key: sender, text: '😂', senderTimestampMs: 3 } });
  react({ key, reaction: { key: sender, text: '', senderTimestampMs: 4 } });
  react({ key, reaction: { key: sender, text: undefined, senderTimestampMs: 5 } });
  assert.deepEqual(out(), [
    { event: 'reaction', chat: PEER, id: 'M1', sender: PEER, emoji: '❤️' },
    { event: 'reaction', chat: PEER, id: 'M1', sender: PEER, emoji: '😂' },
    { event: 'reaction', chat: PEER, id: 'M1', sender: PEER, emoji: '' },
  ]);
});

test('a direct LID reaction learns its alias before choosing chat and sender', () => {
  react({
    key: { remoteJid: PEER_LID, id: 'L1', fromMe: true },
    reaction: { key: { remoteJid: PEER_LID, remoteJidAlt: PEER, fromMe: false, id: 'LR1', addressingMode: 'lid' }, text: '👍' },
  });
  assert.deepEqual(out(), [
    { event: 'merge', from: PEER_LID, to: PEER },
    { event: 'reaction', chat: PEER, id: 'L1', sender: PEER, emoji: '👍' },
  ]);
});

test('group reactions use the reactor key, not the target author or group id', () => {
  // Clear any alias events out of the assertions: only reaction events matter here.
  react({
    key: { remoteJid: GROUP, id: 'G1', fromMe: false, participant: OTHER_LID },
    reaction: { key: { remoteJid: GROUP, fromMe: false, id: 'GR1', participant: PEER_LID, participantAlt: PEER }, text: '🔥' },
  });
  react({
    key: { remoteJid: GROUP, id: 'G2', fromMe: true },
    reaction: { key: { remoteJid: GROUP, fromMe: true, id: 'GR2', participant: ME_LID, participantAlt: ME }, text: '✅' },
  });
  // Encrypted addon decryption emits `{ key: targetKey, reaction: { ...ReactionMessage, key: outerKey } }`.
  react({
    key: { remoteJid: GROUP, id: 'G3', fromMe: true },
    reaction: { key: { remoteJid: GROUP, fromMe: false, id: 'ENC1', participant: OTHER, participantAlt: OTHER_LID }, text: '🎉', senderTimestampMs: 123 },
  });
  // Replacement and removal by the same reactor replace the previous state.
  const sender = { remoteJid: GROUP, fromMe: false, id: 'GR3', participant: PEER_LID, participantAlt: PEER };
  react({ key: { remoteJid: GROUP, id: 'G1', fromMe: false }, reaction: { key: sender, text: '😂' } });
  react({ key: { remoteJid: GROUP, id: 'G1', fromMe: false }, reaction: { key: sender, text: '' } });

  assert.deepEqual(reactions(), [
    { event: 'reaction', chat: GROUP, id: 'G1', sender: PEER, emoji: '🔥' },
    { event: 'reaction', chat: GROUP, id: 'G2', sender: ME, emoji: '✅' },
    { event: 'reaction', chat: GROUP, id: 'G3', sender: OTHER, emoji: '🎉' },
    { event: 'reaction', chat: GROUP, id: 'G1', sender: PEER, emoji: '😂' },
    { event: 'reaction', chat: GROUP, id: 'G1', sender: PEER, emoji: '' },
  ]);
  assert.equal(out().some(e => e.event === 'messages'), false);
});

test('history sync imports attached reactions and reaction messages without extra messages', () => {
  const direct = msg('H1', { conversation: 'hello' }, {
    reactions: [
      { key: { remoteJid: PEER, fromMe: false, id: 'HREACT1' }, text: '❤️' },
      { key: { remoteJid: PEER, fromMe: true, id: 'HREACT2' }, text: '👍' },
    ],
  });
  const group = msg('H2', { conversation: 'group hello' }, {
    key: { remoteJid: GROUP, id: 'H2', fromMe: false, participant: PEER_LID, participantAlt: PEER },
    reactions: [
      { key: { remoteJid: GROUP, fromMe: false, id: 'HREACT3', participant: PEER_LID }, text: '🔥' },
    ],
  });
  // A reaction message from history did not pass through Baileys' cleanMessage:
  // its target key is still written from the sender's point of view.
  const reactionMessage = {
    key: { remoteJid: PEER, id: 'HRM1', fromMe: false },
    message: { reactionMessage: { key: { remoteJid: ME, id: 'OLD1', fromMe: false }, text: '😀' } },
    messageTimestamp: TS,
  };
  sock.emit('messaging-history.set', {
    chats: [],
    contacts: [],
    lidPnMappings: [{ lid: PEER_LID, pn: PEER }],
    messages: [direct, group, reactionMessage],
  });
  const events = out();
  assert.deepEqual(events.map(e => e.event), ['merge', 'messages', 'reaction', 'reaction', 'reaction', 'reaction']);
  assert.equal(events[1].origin, 'history');
  assert.deepEqual(events[1].messages.map((m: any) => m.id), ['H1', 'H2']);
  assert.deepEqual(events.slice(2), [
    { event: 'reaction', chat: PEER, id: 'H1', sender: PEER, emoji: '❤️' },
    { event: 'reaction', chat: PEER, id: 'H1', sender: ME, emoji: '👍' },
    { event: 'reaction', chat: GROUP, id: 'H2', sender: PEER, emoji: '🔥' },
    { event: 'reaction', chat: PEER, id: 'OLD1', sender: PEER, emoji: '😀' },
  ]);
});

test('offline reactions attached to a message arrive with that one message and no extra count', () => {
  receive(msg('O1', { conversation: 'offline' }, {
    reactions: [{ key: { remoteJid: PEER, fromMe: false, id: 'OREACT1' }, text: '👌' }],
  }), 'append');
  const events = out();
  assert.equal(events.length, 2);
  assert.equal(events[0].event, 'messages');
  assert.equal(events[0].origin, 'offline');
  assert.deepEqual(events[0].messages.map((m: any) => m.id), ['O1']);
  assert.deepEqual(events[1], { event: 'reaction', chat: PEER, id: 'O1', sender: PEER, emoji: '👌' });
});

test('a reaction message in messages.upsert is not stored as a message and its reaction is not repeated', () => {
  const reactionMessage = msg('OFFR1', {
    reactionMessage: { key: { remoteJid: PEER, fromMe: true, id: 'OM1' }, text: '❤️' },
  }, { key: { remoteJid: PEER, id: 'OFFR1', fromMe: false } });
  receive(reactionMessage, 'append');
  const expected = [{ event: 'reaction', chat: PEER, id: 'OM1', sender: PEER, emoji: '❤️' }];
  assert.deepEqual(out(), expected);
  // Baileys follows the upsert with messages.reaction from processMessage.
  react({ key: { remoteJid: PEER, id: 'OM1', fromMe: true }, reaction: { key: reactionMessage.key, text: '❤️' } });
  assert.deepEqual(out(), expected);
});

test('own outgoing reaction is durable after success and its echoes do not repeat events', async () => {
  receive(msg('M1', { conversation: 'target' }));
  drain();

  assert.equal(await wa.react({ chat: PEER, id: 'M1', emoji: '❤️' }), null);
  assert.equal(sock.sent.length, 1);
  assert.equal(sock.sent[0]!.chat, PEER);
  assert.equal(sock.sent[0]!.content.react.text, '❤️');
  assert.equal(sock.sent[0]!.content.react.key.remoteJid, PEER);
  assert.equal(sock.sent[0]!.content.react.key.id, 'M1');
  assert.deepEqual(out(), [{ event: 'reaction', chat: PEER, id: 'M1', sender: ME, emoji: '❤️' }]);

  // Baileys' emitOwnEvents path: a local reaction message upsert followed by messages.reaction.
  receive(msg('OWNR1', {
    reactionMessage: { key: { remoteJid: PEER, fromMe: false, id: 'M1' }, text: '❤️' },
  }, { key: { remoteJid: PEER, id: 'OWNR1', fromMe: true } }), 'append');
  react({
    key: { remoteJid: PEER, id: 'M1', fromMe: false },
    reaction: { key: { remoteJid: PEER, fromMe: true, id: 'OWNR1' }, text: '❤️' },
  });
  assert.deepEqual(out(), [{ event: 'reaction', chat: PEER, id: 'M1', sender: ME, emoji: '❤️' }]);

  // Replacement and removal are new states and still send immediately.
  await wa.react({ chat: PEER, id: 'M1', emoji: '😂' });
  react({
    key: { remoteJid: PEER, id: 'M1', fromMe: false },
    reaction: { key: { remoteJid: PEER, fromMe: true, id: 'OWNR2' }, text: '😂' },
  });
  await wa.react({ chat: PEER, id: 'M1', emoji: '' });
  react({
    key: { remoteJid: PEER, id: 'M1', fromMe: false },
    reaction: { key: { remoteJid: PEER, fromMe: true, id: 'OWNR3' }, text: undefined },
  });
  assert.deepEqual(reactions(), [
    { event: 'reaction', chat: PEER, id: 'M1', sender: ME, emoji: '❤️' },
    { event: 'reaction', chat: PEER, id: 'M1', sender: ME, emoji: '😂' },
    { event: 'reaction', chat: PEER, id: 'M1', sender: ME, emoji: '' },
  ]);
  assert.equal(sock.sent.at(-1)!.content.react.text, '');

  // A failed send has no local receipt.
  sock.sendError = new Error('network down');
  await assert.rejects(wa.react({ chat: PEER, id: 'M1', emoji: '😢' }), /network down/);
  sock.sendError = undefined;
  const ok = sock.sendResult;
  sock.sendResult = undefined;
  await assert.rejects(wa.react({ chat: PEER, id: 'M1', emoji: '😢' }), /not sent/);
  sock.sendResult = ok;
  assert.equal(reactions().length, 3);
  await assert.rejects(wa.react({ chat: PEER, id: 'missing', emoji: '😢' }), /message not found/);
});

test('own group reaction receipt and LID echoes keep one sender identity', async () => {
  sock.user = { id: ME, lid: ME_LID, name: 'Me' };
  sock.authState = { creds: { me: { id: ME, lid: ME_LID } } };
  receive(msg('GM1', { conversation: 'group target' }, {
    key: { remoteJid: GROUP, id: 'GM1', fromMe: false, participant: PEER_LID, participantAlt: PEER },
  }));
  drain();

  await wa.react({ chat: GROUP, id: 'GM1', emoji: '👍' });
  const local = reactions();
  assert.deepEqual(local, [{ event: 'reaction', chat: GROUP, id: 'GM1', sender: ME, emoji: '👍' }]);
  drain();

  // Echo from our own LID form on another device must resolve to ME and dedupe.
  react({
    key: { remoteJid: GROUP, id: 'GM1', fromMe: false, participant: PEER_LID },
    reaction: { key: { remoteJid: GROUP, fromMe: true, id: 'GOWN1', participant: ME_LID, participantAlt: ME }, text: '👍' },
  });
  assert.deepEqual(reactions(), []);
});

test('learning an alias after a reaction rekeys the remembered state', () => {
  react({
    key: { remoteJid: PEER_LID, id: 'A1', fromMe: false },
    reaction: { key: { remoteJid: PEER_LID, fromMe: false, id: 'AR1' }, text: '❤️' },
  });
  sock.emit('lid-mapping.update', { lid: PEER_LID, pn: PEER });
  // Same state now arrives in its PN form: no duplicate event.
  react({
    key: { remoteJid: PEER, id: 'A1', fromMe: false },
    reaction: { key: { remoteJid: PEER, fromMe: false, id: 'AR1' }, text: '❤️' },
  });
  react({
    key: { remoteJid: PEER, id: 'A1', fromMe: false },
    reaction: { key: { remoteJid: PEER, fromMe: false, id: 'AR2' }, text: '😀' },
  });
  assert.deepEqual(out(), [
    { event: 'reaction', chat: PEER_LID, id: 'A1', sender: PEER_LID, emoji: '❤️' },
    { event: 'merge', from: PEER_LID, to: PEER },
    { event: 'reaction', chat: PEER, id: 'A1', sender: PEER, emoji: '😀' },
  ]);
});
