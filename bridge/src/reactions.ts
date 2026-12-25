/**
 * Reaction shapes as emitted by the installed baileys 7.3.0.
 *
 * - Live and offline `messages.reaction` items are `{ key: target, reaction }`.
 *   `reaction.key` is the reacting message's own key: process-message builds it
 *   as `{ ...reactionMessage, key: message.key }` (and encrypted addons use the
 *   decrypted ReactionMessage with `key: message.key`).
 * - A received reaction's target key was normalised by Baileys' cleanMessage,
 *   but the alt LID/PN fields live on `reaction.key`; `getKeyAuthor` resolves
 *   the reactor with `participantAlt || remoteJidAlt || participant || remoteJid`.
 * - History sync and imported group history carry `WebMessageInfo.reactions`
 *   with the same `{ key, text }` entries; the event buffer also absorbs
 *   buffered `messages.reaction` events into `message.reactions`.
 * - Replacement and removal are events for the same target and sender; removal
 *   has null/undefined/false/empty `text`.
 */
import { isJidBroadcast, isJidGroup, isJidNewsletter, jidNormalizedUser } from 'baileys';

export interface ReactionKey {
  remoteJid?: string | null;
  remoteJidAlt?: string | null;
  participant?: string | null;
  participantAlt?: string | null;
  fromMe?: boolean | null;
  id?: string | null;
}

const userJid = (jid: string | null | undefined): jid is string =>
  !!jid && !isJidGroup(jid) && !isJidBroadcast(jid) && !isJidNewsletter(jid);

/** LID/PN pairs revealed by the keys of a reaction, for alias learning before resolving ids. */
export function reactionPairs(...keys: (ReactionKey | null | undefined)[]): [string, string][] {
  const pairs: [string, string][] = [];
  for (const key of keys) {
    if (!key) continue;
    if (userJid(key.participant) && userJid(key.participantAlt)) pairs.push([key.participant, key.participantAlt]);
    if (userJid(key.remoteJid) && userJid(key.remoteJidAlt)) pairs.push([key.remoteJid, key.remoteJidAlt]);
  }
  return pairs;
}

/** Baileys' getKeyAuthor precedence, with a group JID never mistaken for a person. */
export function reactionAuthor(key: ReactionKey | null | undefined): string | undefined {
  if (!key) return undefined;
  if (isJidGroup(key.remoteJid ?? undefined) && !key.participant && !key.participantAlt) return undefined;
  const jid = key.participantAlt || key.remoteJidAlt || key.participant || key.remoteJid;
  if (!jid) return undefined;
  const normalized = jidNormalizedUser(jid);
  return userJid(normalized) ? normalized : undefined;
}

/** An absent or falsey reaction text means "removed". */
export function reactionText(text: string | null | undefined): string {
  return typeof text === 'string' ? text : '';
}
