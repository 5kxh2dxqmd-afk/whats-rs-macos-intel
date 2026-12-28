/** The call history the linked device actually receives. No phone-log mutation. */
import { promisify } from 'node:util';
import { inflate } from 'node:zlib';
import { getHistoryMsg, normalizeMessageContent, proto, WAMessageStubType } from 'baileys';
import type { WAMessage } from 'baileys';
import { num } from './convert.ts';
import type { CallHistoryEntry, CallHistoryOutcome } from './protocol.ts';

const CallMessage = proto.Message.CallLogMessage.CallOutcome;
const Result = proto.CallLogRecord.CallResult;
const SyncType = proto.HistorySync.HistorySyncType;
const USER = /^\d{1,32}@(s\.whatsapp\.net|lid)$/;
const GROUP = /^\d{1,32}(?:-\d{1,32})?@g\.us$/;
const ID = /^[a-zA-Z0-9_.:-]{1,192}$/;
const MAX_INLINE_HISTORY = 16 * 1024 * 1024;

type Identity = (jid: string) => string;
type Owns = (jid: string) => boolean;

function timestamp(value: Parameters<typeof num>[0]): number | undefined {
  const seconds = num(value);
  return Number.isSafeInteger(seconds) && seconds > 0 ? seconds : undefined;
}

function duration(value: Parameters<typeof num>[0]): number {
  const seconds = num(value);
  return Number.isSafeInteger(seconds) && seconds >= 0 ? seconds : 0;
}

function person(value: string | null | undefined, canonical: Identity): string | undefined {
  if (!value) return;
  const id = canonical(value);
  return USER.test(id) ? id : undefined;
}

function peopleOnCall(people: (string | undefined)[], owns: Owns, outcome: CallHistoryOutcome): number | undefined {
  const others = new Set(people.filter((id): id is string => !!id && !owns(id)));
  if (!others.size) return;
  return others.size + Number(outcome === 'answered' || outcome === 'answered_elsewhere');
}

/** `null` means a call-related message with no completed outcome to file. */
export function callHistoryMessage(m: WAMessage, chat: string, canonical: Identity, owns: Owns, phoneHistory: boolean): CallHistoryEntry | null | undefined {
  const content = normalizeMessageContent(m.message);
  const log = content?.callLogMesssage;
  const stub = m.messageStubType;
  const missedGroup = stub === WAMessageStubType.CALL_MISSED_GROUP_VIDEO || stub === WAMessageStubType.CALL_MISSED_GROUP_VOICE;
  const missed = missedGroup || stub === WAMessageStubType.CALL_MISSED_VIDEO || stub === WAMessageStubType.CALL_MISSED_VOICE;
  if (!log && !missed) return content?.call ? null : undefined;
  const id = m.key.id;
  const ts = timestamp(m.messageTimestamp);
  if (!id || !ID.test(id) || !ts || (!USER.test(chat) && !GROUP.test(chat)) || owns(chat) || m.key.isViewOnce) return null;
  const fromMe = m.key.fromMe === true;
  if (missed) {
    return { id, chat, sender: person(m.key.participant || m.participant, canonical), fromMe, ts, duration: 0,
      outcome: fromMe ? 'no_answer' : 'missed', source: 'missed', group: missedGroup || GROUP.test(chat),
      video: stub === WAMessageStubType.CALL_MISSED_VIDEO || stub === WAMessageStubType.CALL_MISSED_GROUP_VIDEO };
  }
  // Phone history and messages from another own device may contain a
  // completed call-log bubble. A peer's arbitrary live message is not proof.
  if (!log || (!phoneHistory && !fromMe)) return null;
  const seconds = duration(log.durationSecs);
  let outcome: CallHistoryOutcome;
  switch (log.callOutcome) {
    case CallMessage.CONNECTED: outcome = 'answered'; break;
    case CallMessage.REJECTED: outcome = 'declined'; break;
    case CallMessage.ACCEPTED_ELSEWHERE: outcome = 'answered_elsewhere'; break;
    case CallMessage.FAILED: outcome = 'failed'; break;
    case CallMessage.MISSED:
    case CallMessage.SILENCED_BY_DND:
    case CallMessage.SILENCED_UNKNOWN_CALLER: outcome = fromMe ? 'no_answer' : 'missed'; break;
    default: if (!seconds || log.callOutcome != null) return null; outcome = 'answered';
  }
  const group = GROUP.test(chat) || (log.participants?.length ?? 0) > 1;
  const connected = log.participants?.filter(p => p?.callOutcome === CallMessage.CONNECTED).map(p => person(p?.jid, canonical)) ?? [];
  return { id, chat, sender: person(m.key.participant || m.participant, canonical), fromMe, ts, group, outcome,
    source: 'message', video: log.isVideo === true, duration: seconds,
    participants: group ? peopleOnCall(connected, owns, outcome) : undefined };
}

export function callHistoryRecord(record: proto.ICallLogRecord, canonical: Identity, owns: Owns): CallHistoryEntry | undefined {
  const id = record.callId;
  const ts = timestamp(record.startTime);
  if (!id || !ID.test(id) || !ts || typeof record.isIncoming !== 'boolean') return;
  const fromMe = !record.isIncoming;
  let outcome: CallHistoryOutcome;
  switch (record.callResult) {
    case Result.CONNECTED: outcome = 'answered'; break;
    case Result.REJECTED: outcome = 'declined'; break;
    case Result.ACCEPTEDELSEWHERE: outcome = 'answered_elsewhere'; break;
    case Result.INVALID:
    case Result.FAILED: outcome = 'failed'; break;
    case Result.MISSED:
    case Result.CANCELLED:
    case Result.ABANDONED:
    case Result.UNAVAILABLE: outcome = fromMe ? 'no_answer' : 'missed'; break;
    default: return;
  }
  const caller = person(record.callCreatorJid, canonical);
  const others = new Set(record.participants?.flatMap(participant => {
    const id = person(participant?.userJid, canonical);
    return id && !owns(id) ? [id] : [];
  }));
  if (record.groupJid != null && record.groupJid !== '' && !GROUP.test(record.groupJid)) return;
  const groupChat = record.groupJid && GROUP.test(record.groupJid) ? record.groupJid : undefined;
  const link = record.isCallLink === true;
  const chat = link ? null : groupChat ?? (fromMe ? others.size === 1 ? [...others][0] : undefined : caller);
  if (chat === undefined || (chat && owns(chat))) return;
  const group = link || !!groupChat || others.size > 1;
  const connected = record.participants?.filter(p => p?.callResult === Result.CONNECTED).map(p => person(p?.userJid, canonical)) ?? [];
  return { id, chat, sender: caller, fromMe, ts, outcome, source: 'record', group,
    video: record.isVideo === true, duration: duration(record.duration),
    participants: group ? peopleOnCall(connected, owns, outcome) : undefined };
}

/** Baileys omits callLogRecords when flattening history. Inspect local inline
 * chunks without downloading and decrypting the same remote history twice. */
export async function inlineCallHistory(m: WAMessage): Promise<proto.ICallLogRecord[]> {
  if (!m.key.fromMe || !m.message) return [];
  const notification = getHistoryMsg(m.message);
  const type = notification?.syncType;
  const inline = notification?.initialHistBootstrapInlinePayload;
  if (!inline?.length || inline.length > MAX_INLINE_HISTORY ||
    (type !== SyncType.INITIAL_BOOTSTRAP && type !== SyncType.RECENT && type !== SyncType.FULL && type !== SyncType.NON_BLOCKING_DATA)) return [];
  const data = proto.HistorySync.decode(await promisify(inflate)(inline, { maxOutputLength: MAX_INLINE_HISTORY }));
  return data.syncType === type ? data.callLogRecords : [];
}
