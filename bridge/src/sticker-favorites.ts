import { proto, type WAPatchCreate } from 'baileys';
import { num } from './convert.ts';

/** The account-scoped FavoriteSticker action for an existing original sticker.
 * No upload or caller-supplied media URL. */
export function stickerFavoritePatch(
  sticker: proto.Message.IStickerMessage,
  hash: string,
  favorite: boolean,
  timestamp = Date.now(),
): WAPatchCreate {
  const digest = Buffer.from(sticker.fileSha256 ?? []);
  if (typeof favorite !== 'boolean' || typeof hash !== 'string' || !/^[0-9a-f]{64}$/.test(hash)
    || digest.length !== 32 || digest.toString('hex') !== hash
    || sticker.isLottie || sticker.isAvatar || (sticker.mimetype && sticker.mimetype !== 'image/webp')) {
    throw new Error('unsupported sticker favorite source');
  }
  const stickerAction: proto.SyncActionValue.IStickerAction = { isFavorite: favorite };
  if (favorite) {
    const path = sticker.directPath;
    const size = num(sticker.fileLength);
    if (typeof path !== 'string' || path.length > 4096 || !path.startsWith('/') || path.startsWith('//')
      || /[\s\\#\u0000-\u001f\u007f]/.test(path) || !Number.isSafeInteger(size) || size < 1 || size > 1024 * 1024
      || sticker.mediaKey?.length !== 32 || sticker.fileEncSha256?.length !== 32) {
      throw new Error('unsupported sticker favorite media');
    }
    Object.assign(stickerAction, {
      directPath: path,
      fileEncSha256: sticker.fileEncSha256,
      mediaKey: sticker.mediaKey,
      fileLength: size,
      mimetype: 'image/webp',
      ...(sticker.width ? { width: sticker.width } : {}),
      ...(sticker.height ? { height: sticker.height } : {}),
    });
  }
  return {
    type: 'regular_low',
    apiVersion: 7,
    operation: proto.SyncdMutation.SyncdOperation.SET,
    index: ['favoriteSticker', digest.toString('base64')],
    syncAction: { timestamp, stickerAction },
  };
}
