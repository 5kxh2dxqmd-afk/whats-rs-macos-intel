import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, test } from 'node:test';
import { proto } from 'baileys';
import type { BinaryNode, GroupMetadata, WASocket } from 'baileys';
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
const COMMUNITY = '223@g.us';
const SECOND_COMMUNITY = '224@g.us';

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
  groupQuery?: (node: BinaryNode) => BinaryNode | Promise<BinaryNode>;
  communityGroupInfo?: (parent: string, child: string) => Promise<GroupMetadata & {
    membershipApprovalRequest: boolean;
    adminRequestRequired: boolean;
    hiddenSubgroup: boolean;
  }>;
  communityJoinGroup?: (parent: string, child: string, kind: 'sub_group' | 'default_sub_group') =>
    Promise<{ jid: string; outcome: 'joined' | 'pending' }>;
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
  async query(node: BinaryNode, ...args: unknown[]) {
    this.operations.push(['query', node, ...args]);
    return this.groupQuery?.(node);
  }
  async removeProfilePicture(...args: unknown[]) { this.operations.push(['removePicture', ...args]); }
  async groupInviteCode() { this.operations.push(['invite']); return CODE; }
  async groupRevokeInvite() { this.operations.push(['revoke']); return CODE; }
  async groupGetInviteInfo() { return this.membership; }
  async groupAcceptInvite() { this.operations.push(['accept']); return CHAT; }
  async groupAcceptInviteV4(key: unknown, invite: proto.Message.IGroupInviteMessage) {
    this.operations.push(['acceptV4', key, invite.groupJid]);
    return CHAT;
  }
  async communityAcceptInviteV4(key: unknown, invite: proto.Message.IGroupInviteMessage) {
    this.operations.push(['acceptCommunityV4', key, invite.groupJid]);
    return CHAT;
  }
  async communityMetadata() { return this.membership; }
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

const SUBGROUP = { parent: COMMUNITY, child: CHAT };

function enableCommunityJoin() {
  const parent = { ...socket.membership, id: COMMUNITY, isCommunity: true };
  socket.communityMetadata = async () => parent;
  const subgroup = {
    ...socket.membership,
    linkedParent: COMMUNITY,
    participants: [socket.membership.participants[1]!],
    isCommunityAnnounce: false,
    joinApprovalMode: false,
    membershipApprovalRequest: false,
    adminRequestRequired: false,
    hiddenSubgroup: false,
  };
  socket.communityGroupInfo = async () => subgroup;
  socket.communityJoinGroup = async (parent, child, kind) => {
    socket.operations.push(['joinSubgroup', parent, child, kind]);
    return { jid: child, outcome: 'pending' };
  };
  return { parent, subgroup };
}

test('community join requires both candidate APIs and an explicit matching approval choice', async () => {
  socket.groupQuery = () => stanza('iq', {}, [stanza('communities')]);
  assert.deepEqual(await wa.communities(), { communities: [] });
  await assert.rejects(wa.communitySubgroupPreview(SUBGROUP), /community join unavailable/);
  const { subgroup } = enableCommunityJoin();
  assert.deepEqual(await wa.communities(), { communities: [], subgroupJoin: true });
  socket.operations = [];
  subgroup.adminRequestRequired = true;
  assert.deepEqual(await wa.communitySubgroupPreview(SUBGROUP), {
    outcome: 'ready', subject: 'Fixture group', approval: true,
  });
  await assert.rejects(wa.communitySubgroupJoin({ ...SUBGROUP, approval: false }), /approval changed/);
  assert.deepEqual(socket.operations, []);
  assert.deepEqual(await wa.communitySubgroupJoin({ ...SUBGROUP, approval: true }), { outcome: 'pending' });
  subgroup.membershipApprovalRequest = true;
  assert.deepEqual(await wa.communitySubgroupPreview(SUBGROUP), { outcome: 'pending' });
  assert.deepEqual(await wa.communitySubgroupJoin({ ...SUBGROUP, approval: true }), { outcome: 'pending' });
  assert.deepEqual(socket.operations, [['joinSubgroup', COMMUNITY, CHAT, 'sub_group']]);
});

test('subgroup joining uses the announcements kind and requires fresh membership before reporting joined', async () => {
  const { subgroup } = enableCommunityJoin();
  subgroup.isCommunityAnnounce = true;
  socket.membership = subgroup;
  socket.communityJoinGroup = async (parent, child, kind) => {
    socket.operations.push(['joinSubgroup', parent, child, kind]);
    return { jid: child, outcome: 'joined' };
  };
  await assert.rejects(wa.communitySubgroupJoin({ ...SUBGROUP, approval: false }), /group refused/);
  assert.deepEqual(socket.operations, [['joinSubgroup', COMMUNITY, CHAT, 'default_sub_group']]);

  subgroup.participants.push({ id: MY_LID, phoneNumber: ME });
  const joined = await wa.communitySubgroupPreview(SUBGROUP);
  assert.equal(joined.outcome, 'joined');
  assert.equal(joined.outcome === 'joined' && joined.group.parent, COMMUNITY);
  assert.equal(joined.outcome === 'joined' && joined.group.communityAnnouncement, true);
  assert.equal(socket.operations.length, 1);
});

test('hidden subgroups, mismatched identities and nonmember parents never send a join', async () => {
  const { parent, subgroup } = enableCommunityJoin();
  subgroup.hiddenSubgroup = true;
  await assert.rejects(wa.communitySubgroupJoin({ ...SUBGROUP, approval: false }), /group refused/);
  subgroup.hiddenSubgroup = false;
  subgroup.linkedParent = SECOND_COMMUNITY;
  await assert.rejects(wa.communitySubgroupJoin({ ...SUBGROUP, approval: false }), /group invalid/);
  subgroup.linkedParent = COMMUNITY;
  store.rememberChatLock(CHAT);
  await assert.rejects(wa.communitySubgroupJoin({ ...SUBGROUP, approval: false }), /group refused/);
  assert.deepEqual(socket.operations, []);
});

test('a departed parent and a replaced socket cannot authorize subgroup joins', async () => {
  const { parent, subgroup } = enableCommunityJoin();
  parent.participants = [{ id: PEER }];
  await assert.rejects(wa.communitySubgroupJoin({ ...SUBGROUP, approval: false }), /group refused/);
  parent.participants = [{ id: MY_LID, phoneNumber: ME }];
  let inspecting!: () => void;
  let complete!: (value: typeof subgroup) => void;
  const inspected = new Promise<void>(resolve => { inspecting = resolve; });
  const info = new Promise<typeof subgroup>(resolve => { complete = resolve; });
  socket.communityGroupInfo = () => {
    inspecting();
    return info;
  };
  const original = socket;
  const join = wa.communitySubgroupJoin({ ...SUBGROUP, approval: false });
  await inspected;
  await assert.rejects(wa.communitySubgroupJoin({ ...SUBGROUP, approval: false }), /group failed/);
  socket = new Socket();
  wa.attach(socket as unknown as WASocket, async () => {});
  complete(subgroup);
  await assert.rejects(join, /group offline/);
  assert.deepEqual(original.operations, []);
  assert.deepEqual(socket.operations, []);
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

function receivePrivateInvite(id: string, fields: Partial<proto.Message.IGroupInviteMessage> = {},
  key: Partial<proto.IMessageKey> = {}, wrap: (message: proto.IMessage) => proto.IMessage = message => message) {
  const message = wrap({ groupInviteMessage: {
    groupJid: CHAT, groupName: 'Fixture group', caption: 'Join us',
    inviteCode: CODE, inviteExpiration: Math.floor(Date.now() / 1000) + 3600, ...fields,
  } });
  socket.emit('messages.upsert', {
    type: 'notify', messages: [{
      key: { id, remoteJid: PEER, fromMe: false, ...key },
      message, messageTimestamp: Math.floor(Date.now() / 1000),
    }],
  });
}

test('a private invite only joins on explicit action and confirms membership with the original key', async () => {
  receivePrivateInvite('V4');
  const outbox = store.pending(0);
  assert.equal(JSON.stringify(outbox).includes(CODE), false);
  assert.equal(JSON.stringify(outbox).includes(CHAT), false);
  assert.ok(JSON.stringify(outbox).includes('"canJoin":true'));
  const target = { chat: PEER, id: 'V4' };
  assert.deepEqual(await wa.groupInvitePreview(target),
    { chat: CHAT, subject: 'Fixture group', description: 'Join us', approval: false });
  assert.equal(socket.operations.length, 0);
  const joined = await wa.groupInviteJoin(target);
  assert.equal(joined.chat, CHAT);
  assert.ok(joined.people.includes(ME));
  assert.equal(socket.operations.length, 1);
  const [operation, key, destination] = socket.operations[0]!;
  assert.equal(operation, 'acceptV4');
  assert.deepEqual({ ...(key as proto.IMessageKey) }, { remoteJid: PEER, fromMe: false, id: 'V4' });
  assert.equal(destination, CHAT);
  receivePrivateInvite('V4'); // Older history must not make an accepted invitation usable again.
  await assert.rejects(wa.groupInviteJoin(target), /group refused/);
  assert.equal(socket.operations.length, 1);
});

test('a known PN/LID alias may locate the invite without rewriting its wire sender', async () => {
  store.putAlias(PEER_LID, PEER);
  receivePrivateInvite('alias-v4', {}, { remoteJid: PEER_LID });
  await wa.groupInvitePreview({ chat: PEER, id: 'alias-v4' });
  await wa.groupInviteJoin({ chat: PEER, id: 'alias-v4' });
  const key = socket.operations[0]?.[1] as proto.IMessageKey;
  assert.equal(key.remoteJid, PEER_LID);
});

test('private invite actions reject ambiguous, stale, forwarded, edited, or out-of-scope sources', async () => {
  receivePrivateInvite('actual');
  receivePrivateInvite('forwarded', { contextInfo: { forwardingScore: 1 } });
  receivePrivateInvite('expired', { inviteExpiration: 1 });
  receivePrivateInvite('ours', {}, { fromMe: true });
  receivePrivateInvite('participant', {}, { participant: WRONG });
  receivePrivateInvite('group', {}, { remoteJid: CHAT, participant: PEER });
  receivePrivateInvite('quoted', {}, {}, content => ({ extendedTextMessage: {
    text: 'Forwarded as a quote', contextInfo: { quotedMessage: content },
  } }));
  receivePrivateInvite('edited');
  socket.emit('messages.update', [{ key: { remoteJid: PEER, id: 'edited' },
    update: { message: { editedMessage: { message: { conversation: 'Edited' } } } } }]);
  socket.emit('messages.update', [{ key: { remoteJid: PEER, id: 'late-original' },
    update: { message: { editedMessage: { message: { conversation: 'Edited before replay' } } } } }]);
  receivePrivateInvite('late-original');
  receivePrivateInvite('revoked');
  socket.emit('messages.delete', { keys: [{ remoteJid: PEER, id: 'revoked' }] });
  for (const [chat, id] of [
    [WRONG, 'actual'], [PEER, 'forwarded'], [PEER, 'expired'], [PEER, 'ours'],
    [PEER, 'participant'], [CHAT, 'group'], [PEER, 'quoted'], [PEER, 'edited'],
    [PEER, 'late-original'], [PEER, 'revoked'],
  ] as const) {
    await assert.rejects(wa.groupInvitePreview({ chat, id }), /group (invalid|refused)/);
    await assert.rejects(wa.groupInviteJoin({ chat, id }), /group (invalid|refused)/);
  }
  assert.deepEqual(socket.operations, []);
});

test('parent V4 invites use the community method and never report unconfirmed membership as joined', async () => {
  const parent = proto.Message.GroupInviteMessage.GroupType.PARENT;
  receivePrivateInvite('parent', { groupType: parent });
  socket.membership.isCommunity = true;
  socket.membership.participants.shift();
  await assert.rejects(wa.groupInviteJoin({ chat: PEER, id: 'parent' }), /group refused/);
  assert.equal(socket.operations[0]?.[0], 'acceptCommunityV4');
  await assert.rejects(wa.groupInviteJoin({ chat: PEER, id: 'parent' }), /group refused/);
  assert.equal(socket.operations.length, 1);
  socket.membership.participants.unshift({ id: MY_LID, phoneNumber: ME });
  receivePrivateInvite('parent-new', { groupType: parent });
  assert.equal((await wa.groupInviteJoin({ chat: PEER, id: 'parent-new' })).community, true);
});

test('a V4 join cannot run twice in flight or confirm a different group', async () => {
  receivePrivateInvite('manual-a');
  receivePrivateInvite('manual-b');
  let reply!: (id: string) => void;
  socket.groupAcceptInviteV4 = async () => new Promise(resolve => { reply = resolve; });
  const first = wa.groupInviteJoin({ chat: PEER, id: 'manual-a' });
  await assert.rejects(wa.groupInviteJoin({ chat: PEER, id: 'manual-b' }), /group failed/);
  reply('999@g.us');
  await assert.rejects(first, /group failed/);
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

function stanza(tag: string, attrs: BinaryNode['attrs'] = {}, content?: BinaryNode['content']): BinaryNode {
  return { tag, attrs, content };
}

test('community browsing scopes links to participating parents and keeps confirmed subgroup metadata', async () => {
  socket.groupQuery = node => {
    assert.equal(node.attrs.xmlns, 'w:g2');
    if (node.attrs.to === '@g.us') return stanza('iq', {}, [stanza('groups', {}, [
      stanza('group', { id: '223', subject: 'Fixture community', size: '8' }, [
        stanza('parent'),
        stanza('description', {}, [stanza('body', {}, Buffer.from('Community description'))]),
      ]),
      stanza('group', { id: CHAT, subject: 'Announcements' }, [
        stanza('linked_parent', { jid: COMMUNITY }), stanza('default_sub_group'),
      ]),
      stanza('group', { id: '333', subject: 'Unrelated group' }),
    ])]);
    assert.equal(node.attrs.to, COMMUNITY);
    return stanza('iq', { from: COMMUNITY }, [stanza('sub_groups', {}, [
      stanza('group', { id: CHAT, size: '4' }),
      stanza('group', { id: '334', subject: 'General' }, [stanza('general_chat'), stanza('hidden_group')]),
    ])]);
  };
  const result = JSON.parse(JSON.stringify(await wa.communities()));
  assert.deepEqual(result, { communities: [{
    id: COMMUNITY, name: 'Fixture community', description: 'Community description', participantCount: 8,
    subgroups: [
      { id: CHAT, name: 'Announcements', participantCount: 4, isDefaultSubgroup: true },
      { id: '334@g.us', name: 'General', isGeneralChat: true, isHiddenGroup: true },
    ],
  }] });
  assert.deepEqual(store.pending(0), []);
});

test('community browsing distinguishes empty lists, missing lists and unrelated linked responses', async () => {
  const listing = stanza('iq', {}, [stanza('communities', {}, [
    stanza('community', { id: '223' }), stanza('community', { id: SECOND_COMMUNITY }),
  ])]);
  socket.groupQuery = node => node.attrs.to === '@g.us' ? listing
    : node.attrs.to === COMMUNITY ? stanza('iq', {}, [stanza('sub_groups')]) : stanza('iq');
  const [empty, missing] = (await wa.communities()).communities;
  assert.deepEqual(empty?.subgroups, []);
  assert.equal(missing?.subgroups, undefined);
  socket.groupQuery = node => node.attrs.to === '@g.us' ? listing
    : stanza('iq', {}, [stanza('sub_groups', {}, [stanza('group', { id: CHAT }, [
        stanza('linked_parent', { jid: '888@g.us' }),
      ])])]);
  assert.ok((await wa.communities()).communities.every(row => row.subgroups === undefined));
  socket.groupQuery = () => stanza('iq');
  await assert.rejects(wa.communities(), /group invalid/);
});

test('community replies from a departed account cannot escape or start subgroup queries', async () => {
  let answer!: (value: BinaryNode) => void;
  socket.groupQuery = () => new Promise(resolve => { answer = resolve; });
  const browsing = wa.communities();
  socket.user = { id: WRONG, lid: '9010@lid' };
  answer(stanza('iq', {}, [stanza('communities', {}, [stanza('community', { id: '223' })])]));
  await assert.rejects(browsing, /group offline/);
  assert.equal(socket.operations.length, 1);
  assert.deepEqual(store.pending(0), []);
});
