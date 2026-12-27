import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { request as httpRequest } from 'node:http';
import { Agent, request as httpsRequest } from 'node:https';
import net from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { Readable } from 'node:stream';
import { test } from 'node:test';
import tls from 'node:tls';
import { proto } from 'baileys';
import type { MediaDownloadOptions, WASocket, downloadMediaMessage } from 'baileys';
import { PREVIEW_PROXY_MODE, previewProxyAgent } from '../src/preview-proxy.ts';
import { Store } from '../src/store.ts';
import { WhatsApp } from '../src/wa.ts';

const AUDITED_NODE = process.versions.node === '26.3.1';
const ENDPOINT = 'http://proxy.invalid:8080';

test('the preview proxy rejects unchecked runtimes and does not echo rejected endpoints', () => {
  assert.throws(() => previewProxyAgent(ENDPOINT, '22.20.0'), /requires Node.js 26.3.1/);
  for (const endpoint of [
    undefined, '', 'socks5://proxy.invalid:8080', 'https://proxy.invalid:8080',
    'http://proxy.invalid:0', 'http://proxy.invalid/file', 'http://user:fixture-secret@proxy.invalid:8080',
  ]) {
    assert.throws(() => previewProxyAgent(endpoint, '26.3.1'), {
      message: 'Use an HTTP CONNECT proxy address without credentials.',
    });
  }
});

test('HTTPS and the Baileys WebSocket dial only the HTTP proxy when its connection fails', { skip: !AUDITED_NODE }, async t => {
  const attempts: unknown[] = [];
  const ended = new Error('fixture stopped before a socket opened');
  t.mock.method(net.Socket.prototype, 'connect', () => { throw new Error('unexpected raw connection'); });
  t.mock.method(tls, 'connect', () => { throw new Error('unexpected direct TLS connection'); });
  t.mock.method(net, 'connect', (options: unknown) => {
    attempts.push(options);
    const socket = new net.Socket();
    queueMicrotask(() => socket.destroy(ended));
    return socket;
  });

  const agent = previewProxyAgent(ENDPOINT);
  t.after(() => agent.destroy());
  await assert.rejects(new Promise((resolve, reject) => {
    httpsRequest('https://media.invalid/file', { agent }, resolve).on('error', reject).end();
  }), ended);
  assert.throws(() => httpRequest('http://media.invalid/redirect', { agent }), { code: 'ERR_INVALID_PROTOCOL' });
  const dir = await mkdtemp(join(tmpdir(), 'dak-preview-proxy-'));
  const store = new Store(join(dir, 'bridge.db'));
  const wa = new WhatsApp(dir, store, () => {}, () => {});
  try {
    wa.configurePreviewProxy(ENDPOINT);
    await wa.connect();
    assert.deepEqual(attempts, [
      { host: 'proxy.invalid', port: 8080 },
      { host: 'proxy.invalid', port: 8080 },
    ]);
  } finally {
    await wa.close();
    store.close();
    await rm(dir, { recursive: true, force: true });
  }
});

test('calls and profile-photo fetches are refused before touching the network in proxy mode', { skip: !AUDITED_NODE }, async () => {
  const store = new Store(':memory:');
  const wa = new WhatsApp('.', store, () => {}, () => {});
  try {
    wa.configurePreviewProxy(ENDPOINT);
    await assert.rejects(wa.callLink({ video: false }), /Calls are disabled/);
    await assert.rejects(wa.callDevices(), /Calls are disabled/);
    await assert.rejects(wa.fullPhoto({ chat: '1@s.whatsapp.net' }), /Profile photo downloads are disabled/);
    await assert.rejects(wa.profilePhoto({ chat: '1@s.whatsapp.net' }), /Profile photo downloads are disabled/);
  } finally {
    await wa.close();
    store.close();
  }
});

test('attachment downloads explicitly receive the preview proxy agent', { skip: !AUDITED_NODE }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'dak-proxy-media-'));
  const store = new Store(':memory:');
  const wa = new WhatsApp(dir, store, () => {}, () => {});
  const chat = '15550000001@s.whatsapp.net';
  const id = 'fixture-attachment';
  try {
    wa.configurePreviewProxy(ENDPOINT);
    wa.attach({
      ev: { on: () => {} },
      getStatus: () => 'open',
      destroy: async () => {},
    } as unknown as WASocket, async () => {});
    const raw = proto.WebMessageInfo.encode({
      key: { remoteJid: chat, id },
      message: { imageMessage: { mimetype: 'image/png', fileLength: 5 } },
    }).finish();
    store.putRaw(chat, id, 1, raw);
    const transfer = (async (_message: unknown, _type: unknown, options: MediaDownloadOptions) => {
      assert.ok(options.agent instanceof Agent);
      return Readable.from([Buffer.from('image')]);
    }) as unknown as typeof downloadMediaMessage;
    const result = await wa.download({ chat, id, dir }, transfer);
    assert.equal(await readFile(result.path, 'utf8'), 'image');
  } finally {
    await wa.close();
    store.close();
    await rm(dir, { recursive: true, force: true });
  }
});

test('hello acknowledges the proxy only after validation and a refusal stays offline', { skip: !AUDITED_NODE }, async () => {
  const source = new URL('../src/main.ts', import.meta.url).href;
  const code = `
    import net from 'node:net';
    net.Socket.prototype.connect = () => { throw new Error('unexpected dial'); };
    globalThis.BAILEYS_VERSION = '7.3.1';
    globalThis.BRIDGE_VERSION = 'fixture';
    process.argv[2] = process.argv[1];
    await import(${JSON.stringify(source)});
  `;
  for (const endpoint of [ENDPOINT, 'http://user:fixture-secret@proxy.invalid']) {
    const dir = await mkdtemp(join(tmpdir(), 'dak-proxy-hello-'));
    const child = spawn(process.execPath, ['--input-type=module', '-e', code, dir], {
      stdio: ['pipe', 'pipe', 'ignore'],
    });
    const exited = once(child, 'exit');
    const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
    const ask = async (id: number, method: string, params: object) => {
      child.stdin.write(`${JSON.stringify({ id, method, params })}\n`);
      const line = await lines.next();
      assert.equal(line.done, false, 'expected a bridge reply');
      return JSON.parse(line.value);
    };
    try {
      const hello = await ask(1, 'hello', {
        protocol: 1, accountProof: { owner: null, store: null },
        proxy: { mode: PREVIEW_PROXY_MODE, endpoint },
      });
      if (endpoint === ENDPOINT) {
        assert.equal(hello.ok.proxy, PREVIEW_PROXY_MODE);
        assert.equal(hello.ok.account, null);
      } else {
        assert.equal(hello.error, 'Use an HTTP CONNECT proxy address without credentials.');
        assert.match((await ask(2, 'connect', {})).error, /not been verified/);
        assert.match((await ask(3, 'hello', { protocol: 1 })).error, /already been requested/);
      }
    } finally {
      child.stdin.end();
      await exited;
      await rm(dir, { recursive: true, force: true });
    }
  }
});
