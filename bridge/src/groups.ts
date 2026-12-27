import type { GroupMetadata, GroupParticipant, WASocket } from 'baileys';
import { jidNormalizedUser, S_WHATSAPP_NET } from 'baileys';
import type { GroupEdit, GroupInvitePreview, GroupParticipantResult, GroupSnapshot } from './protocol.ts';

export const groupId = (id: unknown): id is string => typeof id === 'string' && /^[0-9]+(?:-[0-9]+)?@g\.us$/.test(id);
const personId = (id: unknown): id is string => typeof id === 'string' && /^[0-9]+@(?:s\.whatsapp\.net|lid)$/.test(id);
export const inviteCode = (code: unknown): code is string => typeof code === 'string' && /^[A-Za-z0-9]{1,128}$/.test(code);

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
