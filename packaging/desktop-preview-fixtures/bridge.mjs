// Offline line-delimited bridge. All IDs and message content are synthetic.
import { appendFileSync, existsSync, mkdirSync, realpathSync, renameSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { createInterface } from 'node:readline';

const root = process.env.DAK_PREVIEW_TEST_ROOT;
const profile = root && join(root, 'profile');
const data = process.argv[2];
const node = process.env.DAK_PREVIEW_TEST_NODE;
const canonical = (path) => {
  const resolved = realpathSync.native(path);
  return process.platform === 'win32' ? resolved.toLowerCase() : resolved;
};
if (!root || !data || !node || canonical(process.env.DAK_DATA) !== canonical(profile) ||
    canonical(data) !== canonical(join(profile, 'whats-rs-preview', 'state', 'accounts', '1', 'baileys')) ||
    canonical(process.execPath) !== canonical(node)) {
  process.exit(2);
}

const markers = join(root, 'markers');
let generation = 1;
while (existsSync(join(markers, `bridge-${generation}`))) generation++;
const run = join(markers, `bridge-${generation}`);
mkdirSync(run);
// Publish markers atomically so the runner never sees a partial PID.
function mark(name, value = 'ok') {
  const path = join(run, name);
  writeFileSync(`${path}.tmp`, value);
  renameSync(`${path}.tmp`, path);
}
const tracePath = join(run, 'trace.log');
function trace(line) {
  try { appendFileSync(tracePath, `${new Date().toISOString()} ${line}\n`); } catch {}
}

const owner = '10000002@s.whatsapp.net';
const chat = '10000001@s.whatsapp.net';
const store = 'desktop-preview-fixture-v1';
const PREVIEW_PROXY_MODE = 'http-connect-v1';
function validProxyEndpoint(endpoint) {
  if (typeof endpoint !== 'string' || /[\u0000-\u001f\u007f]/.test(endpoint) ||
      !/^http:\/\/[^\s/@?#\\]+\/?$/.test(endpoint)) return false;
  try {
    const url = new URL(endpoint);
    return url.protocol === 'http:' && !!url.hostname && !url.username && !url.password &&
      url.port !== '0' && url.pathname === '/' && !url.search && !url.hash;
  } catch {
    return false;
  }
}
const freshSeq = generation + 1;
const pending = new Set(generation === 1 ? [1, freshSeq] : [generation, freshSeq]);
let phase = 'hello';
let online = false;
trace(`start pid=${process.pid} generation=${generation} pending=${[...pending].join(',')}`);
process.on('exit', (code) => {
  trace(`exit code=${code} phase=${phase} online=${online} pending=${[...pending].join(',')}`);
});
function send(frame, done) {
  process.stdout.write(`${JSON.stringify(frame)}\n`, done);
}
function message(seq) {
  send({ event: 'messages', seq, origin: 'history', messages: [{
    chat, id: `fixture-${seq}`, fromMe: false, ts: 1767225600 + seq,
    kind: 'text', text: `Synthetic message ${seq}`, status: 2,
  }] });
}
function ready() {
  if (online && pending.size === 0 && !existsSync(join(run, 'ready'))) {
    trace('ready');
    mark('ready');
  }
}
function fail(reason) {
  trace(`FAIL ${reason}`);
  mark('error', reason);
  process.exit(2);
}

mark('pid', String(process.pid));
process.exitCode = 1; // EOF alone is not a successful shutdown.
createInterface({ input: process.stdin, crlfDelay: Infinity }).on('line', (line) => {
  let request;
  try {
    request = JSON.parse(line);
  } catch {
    trace('invalid-json');
    return fail('Invalid JSON');
  }
  const { id, method, params } = request ?? {};
  if (!Number.isSafeInteger(id)) {
    trace(`invalid-id method=${String(method)}`);
    return fail(`Invalid request ID (method=${String(method)})`);
  }
  const summary = method === 'ack'
    ? `method=ack seq=${String(params?.seq)}`
    : `method=${String(method)}`;
  trace(`request id=${id} phase=${phase} ${summary}`);
  const reply = (ok = null, done) => send({ id, ok }, done);
  const refuse = (error) => send({ id, error });

  if (phase === 'hello' && method === 'hello') {
    const first = generation === 1;
    if (params?.protocol !== 1 || params.accountProof?.owner !== (first ? null : owner) ||
        params.accountProof?.store !== (first ? null : store)) {
      return fail(`Account or store proof did not match the synthetic archive (generation=${generation}, ` +
        `protocolMatches=${params?.protocol === 1}, ownerMatches=${params.accountProof?.owner === (first ? null : owner)}, ` +
        `storeMatches=${params.accountProof?.store === (first ? null : store)})`);
    }
    const proxy = params?.proxy;
    if (proxy !== undefined) {
      if (!params.accountProof || proxy?.mode !== PREVIEW_PROXY_MODE) {
        return refuse('Invalid preview proxy configuration.');
      }
      if (!validProxyEndpoint(proxy?.endpoint)) {
        return refuse('Use an HTTP CONNECT proxy address without credentials.');
      }
    }
    phase = 'connect';
    trace(`hello accepted generation=${generation} first=${first} proxy=${proxy ? PREVIEW_PROXY_MODE : 'none'}`);
    if (!first) message(generation); // Replay the last committed event before hello.
    return reply({
      protocol: 1, store, lockedChats: [], account: first ? null : [owner],
      ...(proxy !== undefined ? { proxy: PREVIEW_PROXY_MODE } : {}),
    });
  }
  if (phase === 'connect' && method === 'connect') {
    phase = 'connected';
    trace('connect accepted');
    reply();
    send({ event: 'connection', state: 'open', user: { id: owner, name: 'Preview Fixture' } });
    if (generation === 1) send({ event: 'chats', seq: 1, chats: [{ id: chat, name: 'Fixture Chat' }] });
    return message(freshSeq);
  }
  if (method === 'ack' && phase !== 'hello') {
    if (params?.seq === 0) {
      trace('heartbeat');
      mark('heartbeat');
    } else if (!pending.delete(params?.seq)) {
      return fail(`Unexpected event acknowledgement seq=${String(params?.seq)} pending=${[...pending].join(',')}`);
    }
    reply();
    return ready();
  }
  // The bridge contract accepts shutdown at any phase: the desktop supervisor
  // sends it when it stops a bridge during startup, retry or exit.
  if (method === 'shutdown') {
    const wasReady = online && pending.size === 0 && existsSync(join(run, 'ready'));
    if (!wasReady) {
      trace(`shutdown before ready (phase=${phase}, online=${online}, pending=${[...pending].join(',')})`);
      mark('shutdown-before-ready');
    }
    phase = 'stopping';
    trace('shutdown acknowledged');
    return reply(null, () => {
      mark('shutdown');
      process.exit(0);
    });
  }
  if (phase === 'connected') {
    switch (method) {
      case 'account': return reply({ id: owner, name: 'Preview Fixture' });
      case 'communities': return reply({ communities: [] });
      case 'profilePhoto': return reply({ path: null });
      case 'watch': return reply();
      case 'presence':
        online = true;
        trace('presence online');
        reply();
        return ready();
    }
  }
  fail(`Unexpected request for the current fixture phase (method=${String(method)}, id=${id}, ` +
    `phase=${phase}, online=${online}, pending=${[...pending].join(',')})`);
});
