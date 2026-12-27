import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, test } from 'node:test';
import type { GroupMetadata, WASocket } from 'baileys';
import { Store } from '../src/store.ts';
import { WhatsApp } from '../src/wa.ts';

const CHAT = '12036300000-1@g.us';
const ME = '10000001@s.whatsapp.net';
const MY_LID = '9001@lid';
const PEER = '10000002@s.whatsapp.net';
const PEER_LID = '9002@lid';
const OWNER = '9003@lid';
const EXTRA = '10000004@s.whatsapp.net';
const WRONG = '10000005@s.whatsapp.net';
const CODE = 'SyntheticInviteCode';

class Socket extends EventEmitter {
  ev = this;
  ws = new EventEmitter();
  user = { id: ME, lid: MY_LID };
  authState = { creds: { me: this.user } };
  operations: unknown[][] = [];
  membership: GroupMetadata = {
    id: CHAT,
    addressingMode: 'lid' as GroupMetadata['addressingMode'],
    owner: OWNER,
    subject: 'Fixture group',
    desc: 'A fixture',
    participants: [
      { id: MY_LID, phoneNumber: ME, admin: 'admin' },
      { id: PEER_LID, phoneNumber: PEER },
      { id: OWNER, admin: 'superadmin' },
    ],
    announce: true,
    restrict: true,
    ephemeralDuration: 86400,
  };
  participantResult: { jid: string; phoneNumber?: string; status: string }[] = [];
  getStatus() { return 'open' }
  async destroy() {}
  async groupMetadata() { return this.membership; }
  async groupUpdateSubject(...args: unknown[]) { this.operations.push(['subject', ...args]); }
  async groupUpdateDescription(...args: unknown[]) { this.operations.push(['description', ...args]); }
  async groupSettingUpdate(...args: unknown[]) { this.operations.push(['setting', ...args]); }
  async groupMemberAddMode(...args: unknown[]) { this.operations.push(['allowAdd', ...args]); }
  async groupJoinApprovalMode(...args: unknown[]) { this.operations.push(['approval', ...args]); }
  async groupParticipantsUpdate(...args: unknown[]) {
    this.operations.push(['participants', ...args]);
    return this.participantResult;
  }
  async query(...args: unknown[]) { this.operations.push(['query', ...args]); }
  async removeProfilePicture(...args: unknown[]) { this.operations.push(['removePicture', ...args]); }
  async groupInviteCode() { this.operations.push(['invite']); return CODE; }
  async groupRevokeInvite() { this.operations.push(['revoke']); return CODE; }
  async groupGetInviteInfo() { return this.membership; }
  async groupAcceptInvite() { this.operations.push(['accept']); return CHAT; }
}

let dir: string, store: Store, socket: Socket, wa: WhatsApp, live: unknown[];
beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), 'dak-groups-'));
  store = new Store(join(dir, 'bridge.db'));
  socket = new Socket();
  live = [];
  wa = new WhatsApp(dir, store, event => live.push(event), () => {});
  wa.attach(socket as unknown as WASocket, async () => {});
});
afterEach(async () => {
  await wa.close();
  store.close();
  rmSync(dir, { recursive: true, force: true });
});

test('group metadata identifies PN/LID membership and never contains the invite code', async () => {
  socket.membership.inviteCode = CODE;
  const metadata = await wa.groupMetadata({ chat: CHAT });
  assert.deepEqual(metadata, {
    chat: CHAT, subject: 'Fixture group', description: 'A fixture',
    people: [ME, PEER, OWNER], admins: [ME, OWNER], creators: [OWNER],
    admin: true, locked: true, announce: true, membersAdd: false, approval: false,
    timer: 86400, community: false, communityAnnouncement: false,
  });
  assert.equal(JSON.stringify(metadata).includes(CODE), false);
  await assert.rejects(wa.groupMetadata({ chat: PEER }), /group invalid/);
  await assert.rejects(wa.groupMetadata({ chat: '1@g.us' }), /group invalid/);
  socket.membership.participants.shift();
  await assert.rejects(wa.groupMetadata({ chat: CHAT }), /group refused/);
});

test('info edits follow the lock; ordinary members cannot change permissions or reset links', async () => {
  socket.membership.participants[0]!.admin = null;
  const subject = { kind: 'subject', text: ' New subject ' } as const;
  await assert.rejects(wa.groupEdit({ chat: CHAT, edit: subject }), /group refused/);
  socket.membership.restrict = false;
  await wa.groupEdit({ chat: CHAT, edit: subject });
  await wa.groupEdit({ chat: CHAT, edit: { kind: 'description', text: '' } });
  await assert.rejects(wa.groupEdit({ chat: CHAT, edit: { kind: 'permission', permission: 'messages', members: true } }), /group refused/);
  await assert.rejects(wa.groupInviteLink({ chat: CHAT, reset: true }), /group refused/);
  socket.membership.participants.shift();
  await assert.rejects(wa.groupEdit({ chat: CHAT, edit: subject }), /group refused/);
  assert.deepEqual(socket.operations, [['subject', CHAT, 'New subject'], ['description', CHAT, '']]);
});

test('admin permission toggles use the pinned operations and invite codes stay out of the outbox', async () => {
  for (const permission of ['info', 'messages', 'add', 'approval'] as const) {
    await wa.groupEdit({ chat: CHAT, edit: { kind: 'permission', permission, members: true } });
  }
  assert.deepEqual(await wa.groupInviteLink({ chat: CHAT, reset: false }), { code: CODE });
  assert.deepEqual(await wa.groupInviteLink({ chat: CHAT, reset: true }), { code: CODE });
  assert.deepEqual(socket.operations, [
    ['setting', CHAT, 'unlocked'], ['setting', CHAT, 'not_announcement'],
    ['allowAdd', CHAT, 'all_member_add'], ['approval', CHAT, 'on'], ['invite'], ['revoke'],
  ]);
  assert.equal(JSON.stringify(store.pending(0)).includes(CODE), false);
});

test('participant edits protect self and the creator, use addressing mode, and keep per-person failures', async () => {
  const update = (action: 'promote' | 'remove' | 'add', ...people: string[]) =>
    wa.groupEdit({ chat: CHAT, edit: { kind: 'participants', action, people } });
  for (const id of [ME, MY_LID, OWNER, WRONG]) await assert.rejects(update('remove', id), /group refused/);
  await assert.rejects(update('add', CHAT), /group invalid/);
  socket.participantResult = [{ jid: WRONG, status: '200' }];
  assert.deepEqual(await update('promote', PEER), { people: [{ id: PEER, status: 0 }] });
  socket.participantResult = [{ jid: PEER_LID, phoneNumber: PEER, status: '403' }];
  assert.deepEqual(await update('promote', PEER), { people: [{ id: PEER, status: 403 }] });
  socket.membership.participants[0]!.admin = null;
  await assert.rejects(update('add', EXTRA), /group refused/);
  socket.membership.memberAddMode = true;
  socket.participantResult = [{ jid: '9004@lid', phoneNumber: EXTRA, status: '200' }];
  assert.deepEqual(await update('add', EXTRA, EXTRA, PEER), {
    people: [{ id: PEER, status: 409 }, { id: EXTRA, status: 200 }],
  });
  assert.deepEqual(socket.operations, [
    ['participants', CHAT, [PEER_LID], 'promote'],
    ['participants', CHAT, [PEER_LID], 'promote'],
    ['participants', CHAT, [EXTRA], 'add'],
  ]);
});

test('group picture writes are group-targeted and invalidate the thumbnail after confirmation', async () => {
  const picture = (jpeg: string | null) => wa.groupEdit({ chat: CHAT, edit: { kind: 'picture', jpeg } });
  await assert.rejects(picture('not jpeg'), /group invalid/);
  const jpeg = Buffer.from([0xff, 0xd8, 0xff, 0xd9]);
  await picture(jpeg.toString('base64'));
  await picture(null);
  assert.deepEqual(socket.operations, [
    ['query', { tag: 'iq', attrs: { to: '@s.whatsapp.net', type: 'set', xmlns: 'w:profile:picture', target: CHAT },
      content: [{ tag: 'picture', attrs: { type: 'image' }, content: jpeg }] }],
    ['removePicture', CHAT],
  ]);
  assert.deepEqual(live.filter(e => (e as { event: string }).event === 'photoChanged'), [
    { event: 'photoChanged', chat: CHAT, removed: false },
    { event: 'photoChanged', chat: CHAT, removed: true },
  ]);
});

test('public invite preview is limited, and joining must establish membership', async () => {
  assert.deepEqual(await wa.groupInvitePreview({ code: CODE }),
    { chat: CHAT, subject: 'Fixture group', description: 'A fixture', approval: false });
  await assert.rejects(wa.groupInvitePreview({ code: 'https://other.invalid' }), /group invalid/);
  socket.membership.joinApprovalMode = true;
  await assert.rejects(wa.groupInviteJoin({ code: CODE }), /group approval required/);
  assert.deepEqual(socket.operations, []);
  socket.membership.joinApprovalMode = false;
  assert.equal((await wa.groupInviteJoin({ code: CODE })).chat, CHAT);
  socket.membership.participants.shift();
  await assert.rejects(wa.groupInviteJoin({ code: CODE }), /group refused/);
});

test('socket membership notifications distinguish removal of the active account', () => {
  socket.emit('group-participants.update', { id: CHAT, participants: [{ id: PEER_LID }], action: 'remove' });
  socket.emit('group-participants.update', { id: CHAT, participants: [{ id: MY_LID }], action: 'remove' });
  socket.emit('group-participants.update', { id: CHAT, participants: [{ id: ME }], action: 'add' });
  assert.deepEqual(live, [
    { event: 'groupChanged', chat: CHAT },
    { event: 'groupChanged', chat: CHAT, left: true },
    { event: 'groupChanged', chat: CHAT, rejoined: true },
  ]);
});
