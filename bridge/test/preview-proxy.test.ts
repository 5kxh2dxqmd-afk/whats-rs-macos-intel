import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { EventEmitter, once } from 'node:events';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { request as httpRequest } from 'node:http';
import { Agent, request as httpsRequest } from 'node:https';
import net from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { Readable } from 'node:stream';
import { test } from 'node:test';
import tls from 'node:tls';
import { downloadMediaMessage, getWAUploadToServer, proto } from 'baileys';
import type { MediaDownloadOptions, WASocket } from 'baileys';
import { PREVIEW_PROXY_MODE, previewProxyAgent } from '../src/preview-proxy.ts';
import { Store } from '../src/store.ts';
import { WhatsApp } from '../src/wa.ts';

const AUDITED_NODE = process.versions.node === '26.3.1';
const ENDPOINT = 'http://proxy.invalid:8080';
const PEER = '15550000001@s.whatsapp.net';

class FakeSocket extends EventEmitter {
  user = { id: '15550000000@s.whatsapp.net', name: 'Synthetic' };
  ev = this;
  ws = new EventEmitter();
  status = 'open';
  calls: unknown[][] = [];

  getStatus() { return this.status; }

  async destroy() { this.status = 'destroyed'; }

  async sendMessage(...args: any[]) {
    this.calls.push(['send', ...args]);
    const [chat, , options] = args;
    const id = options?.messageId;
    if (id) this.ws.emit('CB:ack,class:message', { attrs: { id, class: 'message', from: chat } });
    return { key: { id, remoteJid: chat, fromMe: true }, messageTimestamp: 1 };
  }
}

test('the preview proxy rejects unchecked runtimes and does not echo rejected endpoints', () => {
  for (const version of ['22.20.0', '26.3.0', '26.3.2', '']) {
    assert.throws(() => previewProxyAgent(ENDPOINT, version), /requires Node\.js 26\.3\.1/);
  }
  for (const endpoint of [
    undefined, null, 123, {}, '', 'http://',
    'socks5://proxy.invalid:8080', 'https://proxy.invalid:8080',
    'http://proxy.invalid:0', 'http://proxy.invalid:00', 'http://proxy.invalid:65536',
    'http://proxy.invalid/file', 'http://proxy.invalid/?q=1', 'http://proxy.invalid/#x',
    'http://proxy.invalid:8080\\', 'http://proxy.invalid:8080\n', 'http://proxy.invalid\u0000:8080',
    'http://user:fixture-secret@proxy.invalid:8080', 'http://user@proxy.invalid:8080',
  ]) {
    assert.throws(() => previewProxyAgent(endpoint, '26.3.1'), {
      message: 'Use an HTTP CONNECT proxy address without credentials.',
    });
  }
  assert.throws(() => previewProxyAgent('http://user:fixture-secret@proxy.invalid:8080', '26.3.1'), error => {
    assert.doesNotMatch((error as Error).message, /fixture-secret/);
    return true;
  });
  assert.ok(previewProxyAgent(`${ENDPOINT}/`, '26.3.1') instanceof Agent);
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

test('proxy environment variables and loopback targets cannot bypass the configured proxy', { skip: !AUDITED_NODE }, async t => {
  const keys = ['HTTPS_PROXY', 'https_proxy', 'HTTP_PROXY', 'http_proxy', 'ALL_PROXY', 'all_proxy', 'NO_PROXY', 'no_proxy', 'NODE_USE_ENV_PROXY'] as const;
  const saved = Object.fromEntries(keys.map(key => [key, process.env[key]]));
  for (const key of keys) {
    process.env[key] = key === 'NODE_USE_ENV_PROXY' ? '0' : key.toLowerCase().includes('no_proxy') ? '*' : 'http://env.invalid:9';
  }
  const attempts: unknown[] = [];
  const ended = new Error('fixture stopped before a socket opened');
  t.after(() => {
    for (const key of keys) {
      if (saved[key] === undefined) delete process.env[key];
      else process.env[key] = saved[key]!;
    }
  });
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
  for (const target of ['https://127.0.0.1/file', 'https://localhost/file', 'https://[::1]/file', 'https://media.invalid/file']) {
    await assert.rejects(new Promise((resolve, reject) => {
      httpsRequest(target, { agent }, resolve).on('error', reject).end();
    }), ended);
  }
  assert.deepEqual(attempts, Array.from({ length: 4 }, () => ({ host: 'proxy.invalid', port: 8080 })));
  assert.throws(() => httpRequest('http://127.0.0.1/redirect', { agent }), { code: 'ERR_INVALID_PROTOCOL' });
  assert.throws(() => httpRequest('http://media.invalid/redirect', { agent }), { code: 'ERR_INVALID_PROTOCOL' });
});

test('a rejected preview proxy configuration fails closed instead of dialing directly', { skip: !AUDITED_NODE }, async t => {
  const dir = await mkdtemp(join(tmpdir(), 'dak-proxy-blocked-'));
  const store = new Store(join(dir, 'bridge.db'));
  const wa = new WhatsApp(dir, store, () => {}, () => {});
  let dials = 0;
  t.mock.method(net.Socket.prototype, 'connect', () => { dials++; throw new Error('unexpected raw connection'); });
  t.mock.method(tls, 'connect', () => { dials++; throw new Error('unexpected direct TLS connection'); });
  t.mock.method(net, 'connect', () => { dials++; throw new Error('unexpected connection'); });
  try {
    assert.throws(() => wa.configurePreviewProxy('http://user:fixture-secret@proxy.invalid:8080'), {
      message: 'Use an HTTP CONNECT proxy address without credentials.',
    });
    await assert.rejects(wa.connect(), /Preview proxy configuration failed/);
    assert.throws(() => wa.configurePreviewProxy(ENDPOINT), /Start a new bridge/);
    assert.throws(() => wa.attach(new FakeSocket() as unknown as WASocket, async () => {}), /Preview proxy configuration failed/);
    assert.equal(dials, 0);
  } finally {
    await wa.close();
    store.close();
    await rm(dir, { recursive: true, force: true });
  }
});

test('calls and profile-photo fetches are refused before touching the network in proxy mode', { skip: !AUDITED_NODE }, async () => {
  const store = new Store(':memory:');
  const wa = new WhatsApp('.', store, () => {}, () => {});
  const originalFetch = globalThis.fetch;
  const unexpected = (what: string) => { throw new Error(`unexpected ${what}`); };
  globalThis.fetch = (() => unexpected('fetch')) as typeof fetch;
  try {
    wa.configurePreviewProxy(ENDPOINT);
    await assert.rejects(wa.callLink({ video: false }), /Calls are disabled/);
    await assert.rejects(wa.callDevices(), /Calls are disabled/);
    await assert.rejects(wa.call({ chat: PEER, video: false }), /Calls are disabled/);
    await assert.rejects(wa.joinCall({ link: 'https://call.whatsapp.com/video/x', video: false }), /Calls are disabled/);
    await assert.rejects(wa.answer({ id: 'fixture', video: false }), /Calls are disabled/);
    await assert.rejects(wa.fullPhoto({ chat: PEER }), /Profile photo downloads are disabled/);
    await assert.rejects(wa.profilePhoto({ chat: PEER }), /Profile photo downloads are disabled/);
  } finally {
    globalThis.fetch = originalFetch;
    await wa.close();
    store.close();
  }
});

test('proxy mode suppresses link previews and refuses remote media paths without touching the network', { skip: !AUDITED_NODE }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'dak-proxy-previews-'));
  const store = new Store(join(dir, 'bridge.db'));
  const sock = new FakeSocket();
  const wa = new WhatsApp(dir, store, () => {}, () => {});
  const originalFetch = globalThis.fetch;
  const fetches: string[] = [];
  globalThis.fetch = (async (input: RequestInfo | URL) => {
    fetches.push(String(input));
    throw new Error('unexpected fetch');
  }) as typeof fetch;
  try {
    wa.configurePreviewProxy(ENDPOINT);
    wa.attach(sock as unknown as WASocket, async () => {});
    sock.emit('settings.update', {
      setting: 'disableLinkPreviews',
      value: proto.SyncActionValue.PrivacySettingDisableLinkPreviewsAction.decode(
        proto.SyncActionValue.PrivacySettingDisableLinkPreviewsAction.encode({ isPreviewsDisabled: false }).finish(),
      ),
    });
    const text = 'Read https://example.invalid/page';
    const preview = { url: 'https://example.invalid/page', matchedText: 'https://example.invalid/page', title: 'Fixture' };
    assert.deepEqual(await wa.send({ chat: PEER, id: 'P1', text, preview }), { ts: 1 });
    assert.deepEqual(sock.calls.at(-1), ['send', PEER, { text, linkPreview: null }, { messageId: 'P1' }]);

    store.putRaw(PEER, 'M1', 5, proto.WebMessageInfo.encode(proto.WebMessageInfo.fromObject({
      key: { remoteJid: PEER, id: 'M1', fromMe: true },
      message: { conversation: 'Fixture' },
      messageTimestamp: 5,
    })).finish());
    assert.equal(await wa.edit({ chat: PEER, id: 'M1', text }), null);
    const editCall = sock.calls.at(-1) as unknown[];
    assert.equal(editCall[0], 'send');
    assert.equal(editCall[1], PEER);
    const editContent = editCall[2] as { text: string; linkPreview: null; edit: { id: string; remoteJid: string; fromMe: boolean } };
    assert.equal(editContent.text, text);
    assert.equal(editContent.linkPreview, null);
    assert.equal(editContent.edit.remoteJid, PEER);
    assert.equal(editContent.edit.id, 'M1');
    assert.equal(editContent.edit.fromMe, true);

    const sent = sock.calls.length;
    for (const chat of [PEER, '123@newsletter']) {
      await assert.rejects(wa.sendFile({ chat, id: 'F1', path: 'https://example.invalid/media.png' }),
        /Media URLs are disabled while using a preview proxy/);
    }
    assert.equal(sock.calls.length, sent);
    assert.deepEqual(fetches, []);
  } finally {
    globalThis.fetch = originalFetch;
    await wa.close();
    store.close();
    await rm(dir, { recursive: true, force: true });
  }
});

test('attachment downloads explicitly receive the preview proxy agent', { skip: !AUDITED_NODE }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'dak-proxy-media-'));
  const store = new Store(':memory:');
  const wa = new WhatsApp(dir, store, () => {}, () => {});
  const chat = PEER;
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
      const proxy = (options.agent as unknown as { options?: { proxyEnv?: { HTTPS_PROXY?: string; NO_PROXY?: string } } }).options;
      assert.equal(proxy?.proxyEnv?.HTTPS_PROXY, ENDPOINT);
      assert.equal(proxy?.proxyEnv?.NO_PROXY, '');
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

test('Baileys download and upload helpers dial only the configured proxy', { skip: !AUDITED_NODE }, async t => {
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
  const message = {
    key: { remoteJid: PEER, id: 'fixture', fromMe: false },
    message: {
      imageMessage: {
        url: 'https://mmg.whatsapp.net/fixture',
        directPath: '/fixture',
        mediaKey: new Uint8Array(32).fill(1),
        mimetype: 'image/png',
        fileLength: 5,
      },
    },
    messageTimestamp: 1,
  };
  await assert.rejects(downloadMediaMessage(message as unknown as Parameters<typeof downloadMediaMessage>[0], 'stream', { agent }), ended);
  assert.deepEqual(attempts, [{ host: 'proxy.invalid', port: 8080 }]);

  attempts.length = 0;
  const dir = await mkdtemp(join(tmpdir(), 'dak-proxy-upload-'));
  try {
    const path = join(dir, 'fixture.bin');
    await writeFile(path, 'image');
    const upload = getWAUploadToServer({
      customUploadHosts: [],
      fetchAgent: agent,
      options: { agent },
      logger: { debug() {}, info() {}, warn() {}, error() {}, child() { return this; } },
    } as unknown as Parameters<typeof getWAUploadToServer>[0], async () => ({
      auth: 'fixture',
      ttl: 0,
      hosts: [{ hostname: 'media.invalid', maxContentLengthBytes: 1024 }],
      fetchDate: new Date(),
    }));
    await assert.rejects(upload(path, { mediaType: 'image', fileEncSha256B64: 'fixture', timeoutMs: 1000 }),
      /Media upload failed/);
    assert.deepEqual(attempts, [{ host: 'proxy.invalid', port: 8080 }]);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test('hello acknowledges the proxy only after validation and a refusal stays offline', { skip: !AUDITED_NODE }, async () => {
  const source = new URL('../src/main.ts', import.meta.url).href;
  const childCode = (baileysVersion: string) => `
    import net from 'node:net';
    net.Socket.prototype.connect = () => { throw new Error('unexpected dial'); };
    globalThis.BAILEYS_VERSION = ${JSON.stringify(baileysVersion)};
    globalThis.BRIDGE_VERSION = 'fixture';
    process.argv[2] = process.argv[1];
    await import(${JSON.stringify(source)});
  `;
  const valid = {
    protocol: 1,
    accountProof: { owner: null, store: null },
    proxy: { mode: PREVIEW_PROXY_MODE, endpoint: ENDPOINT },
  };
  const cases: {
    params: object;
    baileys?: string;
    expectError?: RegExp | string;
    verify?: (ask: (id: number, method: string, params: object) => Promise<any>) => Promise<void>;
  }[] = [
    {
      params: valid,
      verify: async ask => {
        const hello = await ask(1, 'hello', valid);
        assert.equal(hello.ok.proxy, PREVIEW_PROXY_MODE);
        assert.equal(hello.ok.account, null);
        assert.match((await ask(2, 'hello', { protocol: 1 })).error, /already been requested/);
      },
    },
    { params: { ...valid, proxy: { ...valid.proxy, endpoint: 'http://user:fixture-secret@proxy.invalid' } },
      expectError: 'Use an HTTP CONNECT proxy address without credentials.' },
    { params: { ...valid, protocol: 999 }, expectError: 'protocol 1 required' },
    { params: { protocol: 1, proxy: valid.proxy }, expectError: 'Invalid preview proxy configuration.' },
    { params: { ...valid, proxy: { ...valid.proxy, mode: 'socks5' } }, expectError: 'Invalid preview proxy configuration.' },
    { params: valid, baileys: '7.4.0', expectError: 'The preview proxy requires Baileys 7.3.1.' },
    { params: { ...valid, accountProof: { owner: '10000009@s.whatsapp.net', store: 'wrong-store' } },
      expectError: /verify the owner/ },
  ];
  for (const item of cases) {
    const dir = await mkdtemp(join(tmpdir(), 'dak-proxy-hello-'));
    const child = spawn(process.execPath, ['--input-type=module', '-e', childCode(item.baileys ?? '7.3.1'), dir], {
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
      if (item.verify) {
        await item.verify(ask);
      } else {
        const hello = await ask(1, 'hello', item.params);
        assert.equal(hello.ok, undefined);
        if (item.expectError instanceof RegExp) assert.match(hello.error, item.expectError);
        else assert.equal(hello.error, item.expectError);
        assert.doesNotMatch(JSON.stringify(hello), /fixture-secret/);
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
