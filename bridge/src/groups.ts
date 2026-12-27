import type { BinaryNode, GroupMetadata, GroupParticipant, WAMessage, WASocket } from 'baileys';
import { getBinaryNodeChild, getBinaryNodeChildren, getBinaryNodeChildString, jidNormalizedUser, proto, S_WHATSAPP_NET } from 'baileys';
import type { CommunityOverview, CommunitySubgroup, CommunitySubgroupTarget, GroupEdit, GroupInvitePreview, GroupParticipantResult, GroupSnapshot } from './protocol.ts';

export const groupId = (id: unknown): id is string => typeof id === 'string' && /^[0-9]+(?:-[0-9]+)?@g\.us$/.test(id);
const personId = (id: unknown): id is string => typeof id === 'string' && /^[0-9]+@(?:s\.whatsapp\.net|lid)$/.test(id);
export const inviteCode = (code: unknown): code is string => typeof code === 'string' && /^[A-Za-z0-9]{1,128}$/.test(code);
export const privateInviteAddress = (chat: unknown, id: unknown): boolean =>
  personId(chat) && typeof id === 'string' && /^[A-Za-z0-9_-]{1,128}$/.test(id);

export class GroupFailure extends Error {}

/** Never forward upstream errors containing an invite code, subject or participant. */
export async function groupCall<T>(work: () => Promise<T>): Promise<T> {
  try {
    return await work();
  } catch (error) {
    if (error instanceof GroupFailure) throw error;
    if (error instanceof Error && error.message === 'offline') throw new GroupFailure('group offline');
    const code = (error as { output?: { statusCode?: number } } | undefined)?.output?.statusCode;
    const safe = code === 401 || code === 403 ? 'refused'
      : code === 408 || code === 504 ? 'timeout'
        : code === 429 ? 'rate limited'
          : 'failed';
    throw new GroupFailure(`group ${safe}`);
  }
}

type Canonical = (id: string) => string;

type Invite = proto.Message.IGroupInviteMessage;
export function inviteExpiration(invite: Invite): number | undefined {
  const value = invite.inviteExpiration;
  const expires = typeof value === 'number' ? value : value?.toNumber();
  return typeof expires === 'number' && Number.isSafeInteger(expires) && expires >= 0 ? expires : undefined;
}

/** Only a standalone invitation (possibly disappearing) is actionable. */
export function originalGroupInvite(raw: WAMessage | undefined): Invite | undefined {
  for (let message = raw?.message, depth = 0; message && depth < 4; depth++) {
    const content = Object.entries(message).filter(([key, value]) => key !== 'messageContextInfo' && value != null);
    if (content.length !== 1) return undefined;
    if (message.groupInviteMessage) return message.groupInviteMessage;
    message = message.ephemeralMessage?.message;
  }
  return undefined;
}

export function privateGroupInvite(
  raw: WAMessage | undefined,
  chat: string,
  id: string,
  own: string[],
  canonical: Canonical,
  now: number,
) {
  if (!privateInviteAddress(chat, id) || !raw || raw.key.id !== id || raw.key.fromMe || raw.key.isViewOnce
    || raw.messageStubType === proto.WebMessageInfo.StubType.REVOKE) return undefined;
  const sender = raw.key.remoteJid;
  if (!personId(sender) || canonical(sender) !== canonical(chat) || !own.length
    || own.some(me => canonical(me) === canonical(sender))) return undefined;
  const hints = [raw.key.participant, raw.participant, raw.key.participantAlt, raw.key.remoteJidAlt];
  if (hints.some(hint => hint && (!personId(hint) || canonical(hint) !== canonical(sender)))) return undefined;
  const invite = originalGroupInvite(raw);
  if (!invite || !groupId(invite.groupJid) || typeof invite.inviteCode !== 'string'
    || !/^[A-Za-z0-9+/_-]{1,256}={0,2}$/.test(invite.inviteCode)
    || invite.contextInfo?.isForwarded || (invite.contextInfo?.forwardingScore ?? 0) > 0) return undefined;
  const expires = inviteExpiration(invite);
  if (expires === undefined || expires <= now) return undefined;
  const type = proto.Message.GroupInviteMessage.GroupType;
  if (invite.groupType != null && invite.groupType !== type.DEFAULT && invite.groupType !== type.PARENT) return undefined;
  return {
    chat: invite.groupJid, key: raw.key, invite, community: invite.groupType === type.PARENT,
    preview: {
      chat: invite.groupJid,
      subject: invite.groupName ?? '',
      ...(invite.caption ? { description: invite.caption } : {}),
      // The message cannot attest to approval or membership.
      approval: false,
    } satisfies GroupInvitePreview,
  };
}

type Member = { id: string; target: string; aliases: string[]; admin: boolean; creator: boolean };

export function memberIds(participant: GroupParticipant): string[] {
  return [participant.id, participant.phoneNumber, participant.lid]
    .filter((id): id is string => !!id).map(jidNormalizedUser).filter(personId);
}

/** Names from every member form the authorization boundary; an owner tag alone doesn't prove current membership. */
export function groupAccess(meta: GroupMetadata, own: string[], canonical: Canonical) {
  if (!groupId(meta.id) || !Array.isArray(meta.participants)) throw new GroupFailure('group invalid');
  const people = new Map<string, Member>();
  const owners = [meta.owner, meta.ownerPn].filter((id): id is string => !!id).map(canonical);
  for (const participant of meta.participants) {
    const aliases = memberIds(participant);
    const id = aliases.map(canonical).find(id => id.endsWith('@s.whatsapp.net')) ?? aliases[0];
    if (!id || !personId(id) || !aliases.length) continue;
    const previous = people.get(id);
    const superAdmin = participant.admin === 'superadmin' || participant.isSuperAdmin === true;
    const creator = superAdmin
      || aliases.some(alias => owners.includes(canonical(alias))) || previous?.creator === true;
    const admin = superAdmin || participant.admin === 'admin' || participant.isAdmin === true || previous?.admin === true;
    const currentTarget = aliases[0]!;
    const oldTarget = previous?.target;
    const suffix = meta.addressingMode === 'lid' ? '@lid' : '@s.whatsapp.net';
    const target = aliases.find(alias => alias.endsWith(suffix))
      ?? (oldTarget?.endsWith(suffix) ? oldTarget : currentTarget);
    people.set(id, {
      id, target, creator, admin,
      aliases: [...new Set([...aliases, ...(previous?.aliases ?? []), id])],
    });
  }
  const ours = new Set(own.map(jidNormalizedUser).flatMap(id => [id, canonical(id)]));
  const isOwn = (id: string) => ours.has(id) || ours.has(canonical(id));
  const us = [...people.values()].find(member => member.aliases.some(isOwn));
  if (!us) throw new GroupFailure('group refused');
  return {
    admin: us.admin,
    locked: meta.restrict === true,
    membersAdd: meta.memberAddMode === true,
    people: [...people.values()],
    isOwn,
  };
}

type Access = ReturnType<typeof groupAccess>;

export function groupSnapshot(meta: GroupMetadata, access: Access): GroupSnapshot {
  return {
    chat: meta.id,
    subject: typeof meta.subject === 'string' ? meta.subject : '',
    description: typeof meta.desc === 'string' ? meta.desc : '',
    people: access.people.map(member => member.id),
    admins: access.people.filter(member => member.admin).map(member => member.id),
    creators: access.people.filter(member => member.creator).map(member => member.id),
    admin: access.admin,
    locked: access.locked,
    announce: meta.announce === true,
    membersAdd: access.membersAdd,
    approval: meta.joinApprovalMode === true,
    timer: Number.isSafeInteger(meta.ephemeralDuration) && meta.ephemeralDuration! > 0 ? meta.ephemeralDuration! : 0,
    ...(groupId(meta.linkedParent) ? { parent: meta.linkedParent } : {}),
    community: meta.isCommunity === true,
    communityAnnouncement: meta.isCommunityAnnounce === true,
  };
}

export function invitePreview(meta: GroupMetadata): GroupInvitePreview {
  if (!groupId(meta.id)) throw new GroupFailure('group invalid');
  return {
    chat: meta.id,
    subject: typeof meta.subject === 'string' ? meta.subject : '',
    ...(typeof meta.desc === 'string' ? { description: meta.desc } : {}),
    ...(Number.isSafeInteger(meta.size) && meta.size! >= 0 ? { members: meta.size! } : {}),
    approval: meta.joinApprovalMode === true,
  };
}

// These methods are available in the preview candidate, not in the npm pin.
type CommunityJoinSocket = {
  communityGroupInfo(parent: string, child: string): Promise<GroupMetadata & {
    membershipApprovalRequest: boolean;
    adminRequestRequired: boolean;
    hiddenSubgroup: boolean;
  }>;
  communityJoinGroup(parent: string, child: string, kind: 'sub_group' | 'default_sub_group'):
    Promise<{ jid: string; outcome: 'joined' | 'pending' }>;
};

export function supportsCommunityJoin(sock: object): sock is CommunityJoinSocket {
  return 'communityGroupInfo' in sock && typeof sock.communityGroupInfo === 'function'
    && 'communityJoinGroup' in sock && typeof sock.communityJoinGroup === 'function';
}

export async function inspectCommunitySubgroup(
  sock: CommunityJoinSocket,
  { parent, child }: CommunitySubgroupTarget,
  own: string[],
  canonical: Canonical,
) {
  if (!groupId(parent) || !groupId(child) || parent === child) throw new GroupFailure('group invalid');
  const info = await sock.communityGroupInfo(parent, child);
  if (info?.id !== child || info.linkedParent !== parent || info.isCommunity || info.suspended
    || typeof info.membershipApprovalRequest !== 'boolean'
    || typeof info.adminRequestRequired !== 'boolean'
    || typeof info.hiddenSubgroup !== 'boolean' || typeof info.joinApprovalMode !== 'boolean'
    || typeof info.isCommunityAnnounce !== 'boolean' || !Array.isArray(info.participants)) {
    throw new GroupFailure('group invalid');
  }
  const ownIds = new Set(own.map(id => canonical(jidNormalizedUser(id))));
  const member = info.participants.some(person => memberIds(person).some(id => ownIds.has(canonical(id))));
  if (!member && info.hiddenSubgroup) throw new GroupFailure('group refused');
  return {
    member,
    pending: info.membershipApprovalRequest,
    subject: typeof info.subject === 'string' ? info.subject : '',
    approval: info.joinApprovalMode || info.adminRequestRequired,
    kind: info.isCommunityAnnounce ? 'default_sub_group' as const : 'sub_group' as const,
  };
}

function need(allowed: boolean): void {
  if (!allowed) throw new GroupFailure('group refused');
}

function readJpeg(jpeg: unknown): Buffer {
  const max = 1024 * 1024;
  if (typeof jpeg !== 'string' || jpeg.length > Math.ceil(max / 3) * 4) throw new GroupFailure('group invalid');
  const bytes = Buffer.from(jpeg, 'base64');
  if (bytes.length < 4 || bytes.length > max || bytes.toString('base64') !== jpeg
    || bytes[0] !== 0xff || bytes[1] !== 0xd8 || bytes.at(-2) !== 0xff || bytes.at(-1) !== 0xd9) {
    throw new GroupFailure('group invalid');
  }
  return bytes;
}

async function participants(sock: WASocket, chat: string, edit: Extract<GroupEdit, { kind: 'participants' }>, access: Access, canonical: Canonical): Promise<GroupParticipantResult[]> {
  const { action, people } = edit;
  if (!['add', 'remove', 'promote', 'demote'].includes(action)
    || !Array.isArray(people) || !people.length || people.length > 1024 || !people.every(personId)) {
    throw new GroupFailure('group invalid');
  }
  need(access.admin || (action === 'add' && access.membersAdd));
  const targets = new Map<string, { wire: string; aliases: string[] }>();
  const existing: GroupParticipantResult[] = [];
  for (const id of [...new Set(people.map(canonical))]) {
    if (!personId(id)) throw new GroupFailure('group invalid');
    const member = access.people.find(member => member.aliases.includes(id));
    need(!access.isOwn(id) && (action === 'add' || (!!member && !member.creator
      && (action !== 'promote' || !member.admin) && (action !== 'demote' || member.admin))));
    if (action === 'add' && member) existing.push({ id, status: 409 });
    else targets.set(id, { wire: member?.target ?? id, aliases: member?.aliases ?? [id] });
  }
  if (!targets.size) return existing;
  const results = await sock.groupParticipantsUpdate(chat, [...targets.values()].map(target => target.wire), action);
  return existing.concat([...targets].map(([id, target]) => {
    const answers = results.filter(result => [result.jid, result.phoneNumber]
      .filter((jid): jid is string => !!jid).map(jidNormalizedUser)
      .some(jid => target.aliases.includes(jid) || canonical(jid) === id));
    const status = answers.length === 1 ? Number(answers[0]!.status) : 0;
    // Missing or ambiguous replies never turn into local success.
    return { id, status: Number.isInteger(status) && status >= 100 && status <= 599 ? status : 0 };
  }));
}

export async function editGroup(sock: WASocket, chat: string, edit: GroupEdit, access: Access, canonical: Canonical): Promise<null | { people: GroupParticipantResult[] }> {
  if (!edit || typeof edit !== 'object') throw new GroupFailure('group invalid');
  switch (edit.kind) {
    case 'subject': {
      need(access.admin || !access.locked);
      const subject = typeof edit.text === 'string' ? edit.text.trim() : '';
      if (!subject || [...subject].length > 100) throw new GroupFailure('group invalid');
      await sock.groupUpdateSubject(chat, subject);
      break;
    }
    case 'description':
      need(access.admin || !access.locked);
      if (typeof edit.text !== 'string' || [...edit.text].length > 2048) throw new GroupFailure('group invalid');
      await sock.groupUpdateDescription(chat, edit.text);
      break;
    case 'permission':
      need(access.admin);
      if (typeof edit.members !== 'boolean') throw new GroupFailure('group invalid');
      switch (edit.permission) {
        case 'info': await sock.groupSettingUpdate(chat, edit.members ? 'unlocked' : 'locked'); break;
        case 'messages': await sock.groupSettingUpdate(chat, edit.members ? 'not_announcement' : 'announcement'); break;
        case 'add': await sock.groupMemberAddMode(chat, edit.members ? 'all_member_add' : 'admin_add'); break;
        case 'approval': await sock.groupJoinApprovalMode(chat, edit.members ? 'on' : 'off'); break;
        default: throw new GroupFailure('group invalid');
      }
      break;
    case 'participants':
      return { people: await participants(sock, chat, edit, access, canonical) };
    case 'picture':
      need(access.admin || !access.locked);
      if (edit.jpeg === null) await sock.removeProfilePicture(chat);
      // This is the pinned Baileys updateProfilePicture IQ with its target
      // field. The desktop already cropped and encoded the JPEG, so no
      // optional image-processing package is required in the bridge.
      else await sock.query({
        tag: 'iq',
        attrs: { to: S_WHATSAPP_NET, type: 'set', xmlns: 'w:profile:picture', target: chat },
        content: [{ tag: 'picture', attrs: { type: 'image' }, content: readJpeg(edit.jpeg) }],
      });
      break;
    default:
      throw new GroupFailure('group invalid');
  }
  return null;
}

export async function groupLink(sock: WASocket, chat: string, reset: boolean, access: Access): Promise<{ code: string }> {
  need(access.admin);
  if (typeof reset !== 'boolean') throw new GroupFailure('group invalid');
  const code = reset ? await sock.groupRevokeInvite(chat) : await sock.groupInviteCode(chat);
  if (!inviteCode(code)) throw new GroupFailure('group failed');
  return { code };
}

function groupNodeId(node: BinaryNode): string {
  const raw = node.attrs.id;
  const id = raw && !raw.includes('@') ? `${raw}@g.us` : raw;
  if (!groupId(id)) throw new GroupFailure('group invalid');
  return id;
}

function communityCount(node: BinaryNode): number | undefined {
  const size = node.attrs.size;
  if (!size) return getBinaryNodeChildren(node, 'participant').length || undefined;
  if (!/^\d+$/.test(size)) return undefined;
  const count = Number(size);
  return count <= 0xffff_ffff ? count : undefined;
}

function listChildren(node: BinaryNode | undefined, tag: string): BinaryNode[] {
  if (!node || (node.content != null && (
    !Array.isArray(node.content) || node.content.some(child => child.tag !== tag)
  ))) {
    throw new GroupFailure('group invalid');
  }
  return getBinaryNodeChildren(node, tag);
}

function subgroup(node: BinaryNode, id: string): CommunitySubgroup {
  return {
    id,
    name: node.attrs.subject,
    participantCount: communityCount(node),
    ...(getBinaryNodeChild(node, 'default_sub_group') ? { isDefaultSubgroup: true } : {}),
    ...(getBinaryNodeChild(node, 'general_chat') ? { isGeneralChat: true } : {}),
    ...(getBinaryNodeChild(node, 'hidden_group') ? { isHiddenGroup: true } : {}),
  };
}

/** Read the same w:g2 stanzas as the pinned socket's communityFetchAllParticipating
 * and communityFetchLinkedGroups. Those methods collapse a missing list into
 * an empty one and discard the linked group's flags, which matter on refresh. */
export async function browseCommunities(sock: WASocket, checkSession: () => void): Promise<{ communities: CommunityOverview[] }> {
  const overview: BinaryNode = await sock.query({
    tag: 'iq', attrs: { to: '@g.us', type: 'get', xmlns: 'w:g2' },
    content: [{ tag: 'participating', attrs: {},
      content: [{ tag: 'participants', attrs: {} }, { tag: 'description', attrs: {} }],
    }],
  }, 8000);
  checkSession();
  const dedicated = getBinaryNodeChild(overview, 'communities');
  const groups = getBinaryNodeChild(overview, 'groups');
  if (!dedicated && !groups) throw new GroupFailure('group invalid');
  const allGroups = groups ? listChildren(groups, 'group') : [];
  const parents = dedicated ? listChildren(dedicated, 'community')
    : allGroups.filter(node => getBinaryNodeChild(node, 'parent'));
  const byId = new Set<string>();
  const communities = parents.map((node): CommunityOverview => {
    const id = groupNodeId(node);
    if (byId.has(id) || getBinaryNodeChild(node, 'linked_parent')) throw new GroupFailure('group invalid');
    byId.add(id);
    return {
      id,
      name: node.attrs.subject,
      description: getBinaryNodeChildString(getBinaryNodeChild(node, 'description'), 'body') ?? '',
      participantCount: communityCount(node),
    };
  });

  // This participating response may also give stronger flags on groups we
  // joined. Use them only when both sources agree on the same parent.
  const joinedById = new Map<string, BinaryNode>();
  for (const node of allGroups) {
    if (getBinaryNodeChild(node, 'linked_parent')) joinedById.set(groupNodeId(node), node);
  }
  const deadline = Date.now() + 22000;
  const readLinked = async (community: CommunityOverview) => {
    checkSession();
    const remaining = deadline - Date.now();
    if (remaining <= 0) return;
    try {
      const reply: BinaryNode = await sock.query({
        tag: 'iq', attrs: { to: community.id, type: 'get', xmlns: 'w:g2' },
        content: [{ tag: 'sub_groups', attrs: {} }],
      }, Math.min(remaining, 6000));
      if (groupId(reply?.attrs?.from) && reply.attrs.from !== community.id) throw new GroupFailure('group invalid');
      const children = listChildren(getBinaryNodeChild(reply, 'sub_groups'), 'group');
      const seen = new Set<string>();
      community.subgroups = children.map(node => {
        const id = groupNodeId(node);
        const parent = getBinaryNodeChild(node, 'linked_parent')?.attrs.jid;
        if (seen.has(id) || byId.has(id) || (parent !== undefined && parent !== community.id)) {
          throw new GroupFailure('group invalid');
        }
        seen.add(id);
        const light = subgroup(node, id);
        const joined = joinedById.get(id);
        if (joined && getBinaryNodeChild(joined, 'linked_parent')?.attrs.jid === community.id) {
          const full = subgroup(joined, id);
          return {
            ...light,
            name: light.name ?? full.name,
            participantCount: light.participantCount ?? full.participantCount,
            isDefaultSubgroup: light.isDefaultSubgroup ?? full.isDefaultSubgroup,
            isGeneralChat: light.isGeneralChat ?? full.isGeneralChat,
            isHiddenGroup: light.isHiddenGroup ?? full.isHiddenGroup,
          };
        }
        return light;
      });
    } catch {
      // Unknown, unavailable or malformed lists never erase cached links.
    }
    checkSession();
  };
  for (let start = 0; start < communities.length && Date.now() < deadline; start += 4) {
    await Promise.all(communities.slice(start, start + 4).map(readLinked));
  }
  checkSession();
  return { communities };
}
