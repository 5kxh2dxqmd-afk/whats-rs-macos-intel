import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Readable } from 'node:stream';
import { test } from 'node:test';
import type { TestContext } from 'node:test';
import { proto } from 'baileys';
import type { downloadMediaMessage, WASocket } from 'baileys';
import { Store } from '../src/store.ts';
import { WhatsApp } from '../src/wa.ts';

const GROUP = '12345@g.us';
const SENDER = '919800000011@s.whatsapp.net';
const OTHER = '919800000012@s.whatsapp.net';
const ME = '919800000009@s.whatsapp.net';
const TS = 123;

function fixture(t: TestContext) {
  const dir = mkdtempSync(join(tmpdir(), 'dak-motion-'));
  const db = join(dir, 'fixture.db');
  const attach = () => {
    const store = new Store(db);
    const wa = new WhatsApp(dir, store, () => {}, () => {});
    const ev = new EventEmitter();
    wa.attach({
      user: { id: ME }, ev, ws: new EventEmitter(), getStatus: () => 'open', destroy: async () => {},
    } as unknown as WASocket, async () => {});
    return { store, wa, ev };
  };
  let state = attach();
  const close = async () => { await state.wa.close(); state.store.close(); };
  t.after(async () => { await close(); rmSync(dir, { recursive: true, force: true }); });
  return {
    get store() { return state.store; },
    get wa() { return state.wa; },
    async reopen() { await close(); state = attach(); },
    receive(...messages: unknown[]) { state.ev.emit('messages.upsert', { messages, type: 'notify' }); },
    remove(id: string) { state.ev.emit('messages.delete', { keys: [{ id, remoteJid: GROUP }] }); },
    request: {
      chat: GROUP, id: 'PHOTO', motion: {
        kind: 'motionPhoto' as const, dir: join(dir, 'clip'), maxBytes: 3, sender: SENDER, timestamp: TS, fromMe: false,
      },
    },
  };
}

const key = (id: string, participant = SENDER) => ({ id, participant, remoteJid: GROUP, fromMe: false });
const photo = () => ({
  key: key('PHOTO'), messageTimestamp: TS,
  message: { imageMessage: { mimetype: 'image/jpeg', contextInfo: {
    pairedMediaType: proto.ContextInfo.PairedMediaType.MOTION_PHOTO_PARENT,
  } } },
});
const video = (id: string, sender = SENDER, parent = key('PHOTO'), once = false) => ({
  key: key(id, sender), messageTimestamp: TS + 1,
  message: { associatedChildMessage: { message: { videoMessage: {
    mimetype: 'video/mp4', viewOnce: once, mediaKey: Buffer.alloc(32, 7),
    url: 'https://example.invalid/synthetic-clip', fileLength: 3,
  } } }, messageContextInfo: { messageAssociation: {
    associationType: proto.MessageAssociation.AssociationType.MOTION_PHOTO, parentMessageKey: parent,
  } } },
});

const noTransfer = (async () => { assert.fail('ineligible motion bytes were opened'); }) as unknown as typeof downloadMediaMessage;

test('a clip can arrive first and is indexed across restart without becoming a message', async t => {
  const f = fixture(t);
  f.receive(video('VIDEO'), photo());
  assert.equal(f.store.getRaw(GROUP, 'VIDEO'), undefined);
  const rows = f.store.pending(0).flatMap(event => event.event === 'messages' ? event.messages : []);
  assert.deepEqual(rows.map(row => row.id), ['PHOTO']);
  assert.equal(rows[0]?.media?.motionPhoto, true);
  assert.ok(!JSON.stringify(rows).includes('synthetic-clip'));
  await f.reopen();
  assert.equal(f.store.motionChildren(GROUP, 'PHOTO').length, 1);
  await assert.rejects(f.wa.download({ chat: GROUP, id: 'VIDEO', dir: f.request.motion.dir }, noTransfer), /not found/);
  await assert.rejects(f.wa.download({ ...f.request, chat: OTHER }, noTransfer), /not found/);
  await assert.rejects(f.wa.download({ ...f.request, motion: { ...f.request.motion, sender: OTHER } }, noTransfer), /not available/);
  const transfer = (async (m: Parameters<typeof downloadMediaMessage>[0], _type: unknown, _options: unknown, reupload: unknown) => {
    assert.equal(m.key.id, 'VIDEO');
    assert.equal(m.key.participant, SENDER);
    assert.equal(m.message?.videoMessage?.mimetype, 'video/mp4');
    assert.equal(reupload, undefined);
    return Readable.from([Buffer.from('abc')]);
  }) as unknown as typeof downloadMediaMessage;
  const path = join(f.request.motion.dir, 'PHOTO.mp4');
  assert.deepEqual(await f.wa.download(f.request, transfer), { path });
  assert.equal(readFileSync(path, 'utf8'), 'abc');
});

test('mismatched, view-once, or ambiguous children cannot supply the photo clip', async t => {
  const f = fixture(t);
  f.receive(video('WRONG_AUTHOR', OTHER, key('PHOTO', OTHER)), photo(),
    video('WRONG_SCOPE', SENDER, { ...key('PHOTO'), remoteJid: OTHER }),
    video('ONCE', SENDER, key('PHOTO'), true));
  await assert.rejects(f.wa.download(f.request, noTransfer), /not available/);
  f.receive(video('FIRST'), video('SECOND'));
  await assert.rejects(f.wa.download(f.request, noTransfer), /not available/);
  f.remove('SECOND');
  f.receive(video('SECOND'));
  await assert.rejects(f.wa.download({ ...f.request, motion: { ...f.request.motion, maxBytes: 2 } }, noTransfer), /exceeds automatic download limit/);
  const oversized = (async () => Readable.from([Buffer.from('ab'), Buffer.from('cd')])) as unknown as typeof downloadMediaMessage;
  await assert.rejects(f.wa.download(f.request, oversized), /exceeds automatic download limit/);
  assert.deepEqual(readdirSync(f.request.motion.dir), []);
});

test('expiry during transfer and deletion invalidate the link and block history replay', async t => {
  const f = fixture(t);
  f.receive(photo(), video('VIDEO'));
  const expires = Math.floor(Date.now() / 1000) + 60;
  f.store.scheduleExpiry(GROUP, 'VIDEO', expires);
  const transfer = (async () => Readable.from([Buffer.from('abc')])) as unknown as typeof downloadMediaMessage;
  assert.equal((await f.wa.download(f.request, transfer)).motionExpiresAt, expires);
  rmSync(join(f.request.motion.dir, 'PHOTO.mp4'));
  const expiresDuringTransfer = (async () => {
    f.store.scheduleExpiry(GROUP, 'VIDEO', 1);
    return Readable.from([Buffer.from('abc')]);
  }) as unknown as typeof downloadMediaMessage;
  await assert.rejects(f.wa.download(f.request, expiresDuringTransfer), /not available/);
  assert.deepEqual(readdirSync(f.request.motion.dir), []);
  f.store.expire(Math.floor(Date.now() / 1000), chat => chat);
  assert.equal(f.store.motionChildren(GROUP, 'PHOTO').length, 0);
  f.remove('PHOTO');
  f.receive(photo(), video('VIDEO'), video('NEW'));
  assert.equal(f.store.motionChildren(GROUP, 'PHOTO').length, 0);
  await assert.rejects(f.wa.download(f.request, noTransfer), /not found/);
});
