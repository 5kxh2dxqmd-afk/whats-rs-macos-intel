/** Pure conversions from Baileys shapes to the contract in protocol.ts. */
import { WAMessageStubType, isJidGroup, jidNormalizedUser, normalizeMessageContent, getContentType } from 'baileys';
import type { WAMessage, WAMessageContent, proto } from 'baileys';
import type { Kind, Media, Message, Quote, Status } from './protocol.ts';

type Num = number | { toNumber(): number } | null | undefined;
export const num = (v: Num): number => (v == null ? 0 : typeof v === 'number' ? v : v.toNumber());

/** Mute times arrive in milliseconds, everything else in seconds. -1 is "always". */
export const muteSeconds = (v: Num): number => {
  const n = num(v);
  return n < 0 ? Number.MAX_SAFE_INTEGER : n > 1e11 ? Math.floor(n / 1000) : n;
};

/** Baileys: 0 error, 1 pending, 2 server ack, 3 delivered, 4 read, 5 played. */
export const status = (s: number | null | undefined, fallback: Status = 2): Status =>
  s == null ? fallback : (Math.min(4, Math.max(0, s)) as Status);

const media = (m: { mimetype?: string | null; fileLength?: Num; fileName?: string | null; width?: number | null; height?: number | null; seconds?: number | null }): Media => {
  const out: Media = {};
  if (m.mimetype) out.mime = m.mimetype;
  if (m.fileName) out.name = m.fileName;
  if (m.fileLength) out.size = num(m.fileLength);
  if (m.width) out.width = m.width;
  if (m.height) out.height = m.height;
  if (m.seconds) out.seconds = m.seconds;
  return out;
};

interface Body { kind: Kind; text: string; media?: Media; context?: proto.IContextInfo | null }

/** Undefined for messages that are not shown: reactions, edits, key exchange and the like. */
export function body(content: WAMessageContent | null | undefined): Body | undefined {
  const m = normalizeMessageContent(content);
  if (!m) return undefined;
  if (m.conversation) return { kind: 'text', text: m.conversation };
  if (m.extendedTextMessage) return { kind: 'text', text: m.extendedTextMessage.text ?? '', context: m.extendedTextMessage.contextInfo };
  if (m.imageMessage) return { kind: 'image', text: m.imageMessage.caption ?? '', media: media(m.imageMessage), context: m.imageMessage.contextInfo };
  const video = m.videoMessage ?? m.ptvMessage;
  if (video) return { kind: 'video', text: video.caption ?? '', media: media(video), context: video.contextInfo };
  if (m.audioMessage) return { kind: m.audioMessage.ptt ? 'voice' : 'audio', text: '', media: media(m.audioMessage), context: m.audioMessage.contextInfo };
  if (m.documentMessage) return { kind: 'document', text: m.documentMessage.caption ?? '', media: media(m.documentMessage), context: m.documentMessage.contextInfo };
  if (m.stickerMessage) return { kind: 'sticker', text: '', media: media(m.stickerMessage), context: m.stickerMessage.contextInfo };
  const place = m.locationMessage ?? m.liveLocationMessage;
  if (place) return { kind: 'location', text: `${place.degreesLatitude ?? 0}, ${place.degreesLongitude ?? 0}`, context: place.contextInfo };
  if (m.contactMessage) return { kind: 'contact', text: m.contactMessage.displayName ?? '', context: m.contactMessage.contextInfo };
  if (m.contactsArrayMessage) return { kind: 'contact', text: m.contactsArrayMessage.displayName ?? '' };
  const poll = m.pollCreationMessage ?? m.pollCreationMessageV2 ?? m.pollCreationMessageV3;
  if (poll) return { kind: 'poll', text: poll.name ?? '', context: poll.contextInfo };
  if (m.protocolMessage || m.reactionMessage || m.encReactionMessage || m.pollUpdateMessage || m.keepInChatMessage || m.pinInChatMessage) return undefined;
  const type = getContentType(m);
  if (!type || type === 'senderKeyDistributionMessage' || type === 'messageContextInfo') return undefined;
  return { kind: 'unsupported', text: '' };
}

const LABEL: Partial<Record<Kind, string>> = {
  image: 'Photo', video: 'Video', audio: 'Audio', voice: 'Voice message', document: 'Document',
  sticker: 'Sticker', location: 'Location', contact: 'Contact', poll: 'Poll',
};

export function message(m: WAMessage, chat: string, id: (jid: string) => string, me: string | undefined): Message | undefined {
  if (!m.key.id) return undefined;
  let b = body(m.message);
  if (!b) {
    if (m.messageStubType === WAMessageStubType.CIPHERTEXT) b = { kind: 'unsupported', text: '' };
    else if (m.messageStubType === WAMessageStubType.REVOKE) b = { kind: 'deleted', text: '' };
    else return undefined;
  }
  const fromMe = !!m.key.fromMe;
  const out: Message = { id: m.key.id, chat, fromMe, ts: num(m.messageTimestamp as Num), kind: b.kind, text: b.text, status: status(m.status, fromMe ? 2 : 3) };
  const who = fromMe ? me : (m.key.participant ?? m.participant ?? (isJidGroup(chat) ? undefined : chat));
  if (who) out.sender = id(who);
  if (m.pushName && !fromMe) out.senderName = m.pushName;
  if (b.media) out.media = b.media;
  const c = b.context;
  if (c?.stanzaId && c.quotedMessage) {
    const q = body(c.quotedMessage);
    const quote: Quote = { id: c.stanzaId, text: q ? q.text || LABEL[q.kind] || 'Message' : 'Message' };
    if (c.participant) quote.sender = id(jidNormalizedUser(c.participant));
    out.quote = quote;
  }
  return out;
}
