import { lstat, open } from 'node:fs/promises';
import { basename, isAbsolute, join } from 'node:path';
import type { AnyMessageContent, proto } from 'baileys';
import type { DownloadedStickerPack, SendFile } from './protocol.ts';

const LIMIT = 1024 * 1024;

async function stagedFile(path: string): Promise<Buffer> {
  const known = await lstat(path);
  if (!known.isFile() || known.size < 1 || known.size > LIMIT) throw new Error('invalid pack image');
  const file = await open(path, 'r');
  try {
    const actual = await file.stat();
    if (!actual.isFile() || actual.size !== known.size || actual.dev !== known.dev || actual.ino !== known.ino) {
      throw new Error('pack image changed');
    }
    const bytes = Buffer.allocUnsafe(known.size + 1);
    let offset = 0;
    while (offset < bytes.length) {
      const { bytesRead } = await file.read(bytes, offset, bytes.length - offset, offset);
      if (!bytesRead) break;
      offset += bytesRead;
    }
    if (offset !== known.size) throw new Error('pack image changed');
    return bytes.subarray(0, offset);
  } finally {
    await file.close();
  }
}

export async function stickerPackContent(
  pack: NonNullable<SendFile['stickerPack']>,
  publisher: string,
): Promise<AnyMessageContent> {
  if (!pack || typeof pack.dir !== 'string' || !isAbsolute(pack.dir)
    || !basename(pack.dir).startsWith('send-pack-') || !(await lstat(pack.dir)).isDirectory()
    || typeof pack.name !== 'string' || !pack.name.trim() || pack.name.length > 128
    || !Array.isArray(pack.emojis) || !pack.emojis.length || pack.emojis.length > 60
    || pack.emojis.some(list => !Array.isArray(list) || list.some(emoji => typeof emoji !== 'string' || emoji.length > 64))
    || pack.emojis.reduce((sum, list) => sum + list.length, 0) > 180) {
    throw new Error('invalid sticker pack');
  }
  const cover = await stagedFile(join(pack.dir, 'cover.png'));
  if (!cover.subarray(0, 8).equals(Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]))) {
    throw new Error('sticker pack cover must be a PNG');
  }
  const stickers = [];
  for (const [index, emojis] of pack.emojis.entries()) {
    const data = await stagedFile(join(pack.dir, `${String(index).padStart(3, '0')}.webp`));
    if (data.toString('ascii', 0, 4) !== 'RIFF' || data.toString('ascii', 8, 12) !== 'WEBP') {
      throw new Error('sticker pack images must be WebP');
    }
    stickers.push({ data, emojis });
  }
  return { stickerPack: { name: pack.name, publisher, cover, stickers } };
}

export function stickerPackFiles(pack: proto.Message.IStickerPackMessage): DownloadedStickerPack {
  const stickers = pack.stickers ?? [];
  if (!stickers.length || stickers.length > 60) throw new Error('invalid sticker pack size');
  const files = new Set<string>();
  let totalEmojis = 0;
  const result: DownloadedStickerPack = {
    stickers: stickers.map(({ fileName, emojis }) => {
      if (!fileName || fileName.length > 512 || !fileName.toLowerCase().endsWith('.webp') || files.has(fileName)) {
        throw new Error('unsupported sticker pack image');
      }
      files.add(fileName);
      totalEmojis += emojis?.length ?? 0;
      if (totalEmojis > 180 || emojis?.some(emoji => emoji.length > 64)) throw new Error('invalid sticker pack metadata');
      return { fileName, emojis: emojis ?? [] };
    }),
  };
  if (pack.trayIconFileName) {
    if (pack.trayIconFileName.length > 512) throw new Error('invalid sticker pack tray icon');
    result.tray = pack.trayIconFileName;
  }
  return result;
}
