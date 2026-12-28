import { proto, type WAPatchCreate } from 'baileys';

function bytes(value: unknown): Buffer | undefined {
  if (value instanceof Uint8Array) return Buffer.from(value.buffer, value.byteOffset, value.byteLength);
  if (Array.isArray(value) && value.every(byte => typeof byte === 'number' && Number.isInteger(byte) && byte >= 0 && byte <= 255)) {
    return Buffer.from(value);
  }
  return undefined;
}

function integer(value: unknown): number | undefined {
  if (typeof value === 'number') return value;
  if (value && typeof value === 'object' && typeof (value as { toNumber?: unknown }).toNumber === 'function') {
    const number = (value as { toNumber(): unknown }).toNumber();
    if (typeof number === 'number') return number;
  }
  return undefined;
}

function dimension(value: unknown): number | undefined {
  if (value == null || value === 0) return undefined;
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 1 || value > 0xffffffff) {
    throw new Error('unsupported sticker favorite media');
  }
  return value;
}

function record(value: unknown): Record<string, unknown> | undefined {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return undefined;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null ? value as Record<string, unknown> : undefined;
}

/** Validate a sticker content hash from app-state sync and return lowercase hex. */
export function stickerSyncHash(value: unknown): string | undefined {
  if (typeof value !== 'string' || value.length > 44) return undefined;
  if (/^[0-9a-fA-F]{64}$/.test(value)) return value.toLowerCase();
  const base64 = /^(?:[A-Za-z0-9+/]{43}=?|[A-Za-z0-9_-]{43}=?)$/.test(value);
  if (!base64) return undefined;
  const normalized = value.replace(/-/g, '+').replace(/_/g, '/');
  const bytes = Buffer.from(normalized, 'base64');
  if (bytes.length !== 32 || bytes.toString('base64').replace(/=+$/, '') !== normalized.replace(/=+$/, '')) {
    return undefined;
  }
  return bytes.toString('hex');
}

/** A candidate upstream `stickers.favorite` app-state event, or undefined. */
export function stickerFavoriteSync(value: unknown): { hash: string; favorite: boolean } | undefined {
  const event = record(value);
  if (!event || !Object.keys(event).every(key => key === 'fileSha256' || key === 'isFavorite' || key === 'sticker')) {
    return undefined;
  }
  const hash = stickerSyncHash(event.fileSha256);
  if (!hash || typeof event.isFavorite !== 'boolean') return undefined;
  const sticker = record(event.sticker);
  if (!sticker) return undefined;
  if (Object.hasOwn(sticker, 'isFavorite')
    && (typeof sticker.isFavorite !== 'boolean' || sticker.isFavorite !== event.isFavorite)) {
    return undefined;
  }
  return { hash, favorite: event.isFavorite };
}

/** A candidate upstream `stickers.remove-recent` app-state event, or undefined. */
export function stickerRecentRemovedSync(value: unknown): { hash: string; lastStickerSentTs?: number } | undefined {
  const event = record(value);
  if (!event || !Object.keys(event).every(key => key === 'fileSha256' || key === 'lastStickerSentTs')) {
    return undefined;
  }
  const hash = stickerSyncHash(event.fileSha256);
  if (!hash) return undefined;
  const timestamp = event.lastStickerSentTs;
  if (timestamp !== undefined && (typeof timestamp !== 'number' || !Number.isFinite(timestamp)
    || !Number.isSafeInteger(timestamp) || timestamp < 0)) {
    return undefined;
  }
  return { hash, ...(timestamp !== undefined ? { lastStickerSentTs: timestamp } : {}) };
}

/** The account-scoped FavoriteSticker action for an existing original sticker.
 * No upload or caller-supplied media URL. */
export function stickerFavoritePatch(
  sticker: proto.Message.IStickerMessage,
  hash: string,
  favorite: boolean,
  timestamp = Date.now(),
): WAPatchCreate {
  const digest = bytes(sticker.fileSha256);
  if (typeof favorite !== 'boolean' || typeof hash !== 'string' || !/^[0-9a-f]{64}$/.test(hash)
    || !digest || digest.length !== 32 || digest.toString('hex') !== hash
    || sticker.isLottie || sticker.isAvatar
    || (sticker.mimetype != null && sticker.mimetype !== '' && sticker.mimetype !== 'image/webp')) {
    throw new Error('unsupported sticker favorite source');
  }
  const stickerAction: proto.SyncActionValue.IStickerAction = { isFavorite: favorite };
  if (favorite) {
    const path = sticker.directPath;
    const size = integer(sticker.fileLength);
    const mediaKey = bytes(sticker.mediaKey);
    const encSha = bytes(sticker.fileEncSha256);
    if (typeof path !== 'string' || path.length > 4096 || !path.startsWith('/') || path.startsWith('//')
      || /[\s\\#\u0000-\u001f\u007f]/.test(path)
      || size === undefined || !Number.isSafeInteger(size) || size < 1 || size > 1024 * 1024
      || !mediaKey || mediaKey.length !== 32 || !encSha || encSha.length !== 32) {
      throw new Error('unsupported sticker favorite media');
    }
    const width = dimension(sticker.width);
    const height = dimension(sticker.height);
    Object.assign(stickerAction, {
      directPath: path,
      fileEncSha256: encSha,
      mediaKey,
      fileLength: size,
      mimetype: 'image/webp',
      ...(width ? { width } : {}),
      ...(height ? { height } : {}),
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
