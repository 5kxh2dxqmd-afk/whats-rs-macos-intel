import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { stickerPackContent, stickerPackFiles } from '../src/sticker-packs.ts';

test('outbound packs read bounded, fixed staged files and preserve emoji metadata', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'send-pack-'));
  try {
    const cover = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
    const sticker = Buffer.from('RIFF\x04\x00\x00\x00WEBP', 'binary');
    await writeFile(join(dir, 'cover.png'), cover);
    await writeFile(join(dir, '000.webp'), sticker);
    const input = { dir, name: 'Fixture', emojis: [['😺']] };
    const content = await stickerPackContent(input, 'Publisher');
    assert.deepEqual(content, {
      stickerPack: { name: 'Fixture', publisher: 'Publisher', cover, stickers: [{ data: sticker, emojis: ['😺'] }] },
    });

    await writeFile(join(dir, '000.webp'), Buffer.alloc(1024 * 1024 + 1));
    await assert.rejects(stickerPackContent(input, 'Publisher'), /invalid pack image/);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('incoming pack descriptors reject unsupported and duplicate artwork', () => {
  assert.deepEqual(stickerPackFiles({
    stickers: [{ fileName: 'first.webp', emojis: ['😺'] }],
    trayIconFileName: 'tray.png',
  }), {
    stickers: [{ fileName: 'first.webp', emojis: ['😺'] }],
    tray: 'tray.png',
  });
  assert.throws(() => stickerPackFiles({ stickers: [{ fileName: 'unsupported.lottie' }] }), /unsupported/);
  assert.throws(() => stickerPackFiles({ stickers: [{ fileName: 'first.webp' }, { fileName: 'first.webp' }] }), /unsupported/);
});
