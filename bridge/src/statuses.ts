import { promisify } from 'node:util';
import { inflate } from 'node:zlib';
import { downloadHistory, getHistoryMsg, normalizeMessageContent, proto } from 'baileys';
import type { WAMessage } from 'baileys';
import { body, num } from './convert.ts';
import type { Story } from './protocol.ts';

export const STATUS_CHAT = 'status@broadcast';
const STATUS_LIFE = 24 * 60 * 60;
const MAX_STATUS_HISTORY = 16 * 1024 * 1024;
const USER_JID = /^\d+(?::\d+)?@(?:s\.whatsapp\.net|lid)$/;

type Privacy = proto.SyncActionValue.IStatusPrivacyAction;
const Mode = proto.SyncActionValue.StatusPrivacyAction.StatusDistributionMode;
const unavailable = () => new Error('Your status audience has not reached this device yet');

/** Resolve only the audience named by the phone's status privacy action. */
export function statusAudience(
  privacy: Privacy | undefined,
  saved: Iterable<string>,
  own: ReadonlySet<string>,
  canonical: (jid: string) => string,
): string[] {
  const people = (ids: readonly string[] | undefined | null) => {
    if (!Array.isArray(ids) || ids.some(id => typeof id !== 'string' || !USER_JID.test(id))) throw unavailable();
    return ids.map(canonical);
  };
  // A future or multi-audience mode cannot be reduced to one known mode.
  if (privacy?.mode == null || privacy.modes?.some(mode => mode !== privacy.mode)) throw unavailable();
  let list: string[];
  switch (privacy.mode) {
    case Mode.CONTACTS:
      list = Array.from(saved, canonical);
      break;
    case Mode.ALLOW_LIST:
      list = people(privacy.userJid);
      break;
    case Mode.DENY_LIST: {
      const excluded = new Set(people(privacy.userJid));
      // The wire can't distinguish an omitted repeated field from an empty list.
      if (!excluded.size || [...excluded].some(jid => !jid.endsWith('@s.whatsapp.net'))) throw unavailable();
      // An unmapped saved LID could be one of the excluded phone numbers.
      list = Array.from(saved, canonical).filter(jid => jid.endsWith('@s.whatsapp.net') && !excluded.has(jid));
      break;
    }
    case Mode.CLOSE_FRIENDS:
    case Mode.CUSTOM_LIST: {
      const selected = privacy.customLists?.filter(list => list?.isSelected === true);
      if (selected?.length !== 1) throw unavailable();
      list = people(selected[0]!.userJid);
      break;
    }
    default:
      throw unavailable();
  }
  const audience = [...new Set(list)].filter(jid => USER_JID.test(jid) && !own.has(jid));
  if (!audience.length) throw new Error('No contacts to share the status with');
  return audience;
}

export function storyExpiry(ts: number, now = Math.floor(Date.now() / 1000)): number | undefined {
  if (!Number.isSafeInteger(ts) || ts <= 0 || ts > now + 5 * 60 || ts + STATUS_LIFE <= now) return undefined;
  return ts + STATUS_LIFE;
}

export function statusSender(m: WAMessage): string | undefined {
  const sender = m.key.participant || m.participant;
  return sender && USER_JID.test(sender) ? sender : undefined;
}

export function statusStory(
  m: WAMessage, canonical: (jid: string) => string, self?: string, now?: number,
): Story | undefined {
  const { id, fromMe, remoteJid } = m.key;
  if (remoteJid !== STATUS_CHAT || !id || m.key.isViewOnce) return undefined;
  const original = statusSender(m);
  const sender = fromMe ? self : original && canonical(original);
  const ts = num(m.messageTimestamp);
  if (!sender || !storyExpiry(ts, now)) return undefined;
  const content = body(m.message);
  if (content?.kind !== 'text' && content?.kind !== 'image' && content?.kind !== 'video' && content?.kind !== 'gif') return undefined;
  const background = normalizeMessageContent(m.message)?.extendedTextMessage?.backgroundArgb;
  return {
    id, sender, fromMe: !!fromMe, ts, kind: content.kind, text: content.text,
    ...(m.pushName ? { senderName: m.pushName } : {}),
    ...(content.media ? { media: content.media } : {}),
    ...(typeof background === 'number' ? { background: background >>> 0 } : {}),
  };
}

/** Baileys 7.3.1 processes this notification but omits statusV3Messages from
 * the history event. Read only the account's status-specific bootstrap. */
export async function statusHistory(m: WAMessage, mediaHost: () => string): Promise<WAMessage[]> {
  if (!m.key.fromMe || !m.message) return [];
  const notification = getHistoryMsg(m.message);
  const type = proto.HistorySync.HistorySyncType.INITIAL_STATUS_V3;
  if (notification?.syncType !== type) return [];
  const inline = notification.initialHistBootstrapInlinePayload;
  const chunk = inline?.length
    ? proto.HistorySync.decode(await promisify(inflate)(inline, { maxOutputLength: MAX_STATUS_HISTORY }))
    : await downloadHistory(notification, { signal: AbortSignal.timeout(15_000) }, mediaHost(), MAX_STATUS_HISTORY);
  if (chunk.syncType !== type) return [];
  return chunk.statusV3Messages.filter((post): post is WAMessage => post?.key?.remoteJid === STATUS_CHAT);
}
