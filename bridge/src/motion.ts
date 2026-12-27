import { proto } from 'baileys';
import type { WAMessageContent } from 'baileys';

const MOTION = proto.MessageAssociation.AssociationType.MOTION_PHOTO;
const PAIRED = proto.ContextInfo.PairedMediaType;

/** Keep the associated-child envelope: normalizeMessageContent strips it. */
function envelope(content: WAMessageContent | null | undefined) {
  let protectedContent = false;
  for (let depth = 0; content && depth < 6; depth++) {
    const once = content.viewOnceMessage ?? content.viewOnceMessageV2 ?? content.viewOnceMessageV2Extension;
    const wrapper = once ?? content.ephemeralMessage ?? content.deviceSentMessage;
    if (!wrapper) return { content, protectedContent };
    protectedContent ||= !!once;
    content = wrapper.message;
  }
}

export function isMotionPhoto(content: WAMessageContent | null | undefined): boolean {
  const original = envelope(content);
  const image = original?.content.imageMessage;
  return !!image && !original?.protectedContent && !image.viewOnce
    && image.contextInfo?.pairedMediaType === PAIRED.MOTION_PHOTO_PARENT;
}

/** Recognize hidden motion traffic even when malformed. Only a typed
 * association with an explicit parent key is eligible for playback. */
export function motionChild(content: WAMessageContent | null | undefined) {
  const original = envelope(content);
  if (!original) return;
  const { content: outer, protectedContent } = original;
  const child = outer.associatedChildMessage?.message ?? outer;
  const video = child.videoMessage;
  const associations = [outer.messageContextInfo?.messageAssociation];
  if (child !== outer) associations.push(child.messageContextInfo?.messageAssociation);
  const links = associations.filter(link => link?.associationType === MOTION);
  if (!links.length && video?.contextInfo?.pairedMediaType !== PAIRED.MOTION_PHOTO_CHILD) return;
  const parents = links.map(link => link?.parentMessageKey);
  const parent = parents[0]?.id;
  if (protectedContent || child.viewOnceMessage || child.viewOnceMessageV2 || child.viewOnceMessageV2Extension
    || !video || video.viewOnce || video.mimetype?.split(';')[0]?.trim().toLowerCase() !== 'video/mp4'
    || video.mediaKey?.length !== 32 || !(video.directPath || video.url)
    || !parent || !parents.every(key => !!key && key.id === parent)) return {};
  return { parent, parents, video };
}
