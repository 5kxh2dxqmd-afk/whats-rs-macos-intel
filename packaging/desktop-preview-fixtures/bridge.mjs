// Offline line-delimited bridge. All IDs and message content are synthetic.
import { existsSync, mkdirSync, realpathSync, renameSync, writeFileSync } from 'node:fs';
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

const owner = '10000002@s.whatsapp.net';
const chat = '10000001@s.whatsapp.net';
const store = 'desktop-preview-fixture-v1';
const freshSeq = generation + 1;
const pending = new Set(generation === 1 ? [1, freshSeq] : [generation, freshSeq]);
let phase = 'hello';
let online = false;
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
  if (online && pending.size === 0 && !existsSync(join(run, 'ready'))) mark('ready');
}
function fail(reason) {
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
    return fail('Invalid JSON');
  }
  const { id, method, params } = request ?? {};
  if (!Number.isSafeInteger(id)) return fail('Invalid request ID');
  const reply = (ok = null, done) => send({ id, ok }, done);

  if (phase === 'hello' && method === 'hello') {
    const first = generation === 1;
    if (params?.protocol !== 1 || params.accountProof?.owner !== (first ? null : owner) ||
        params.accountProof?.store !== (first ? null : store)) {
      return fail('Account or store proof did not match the synthetic archive');
    }
    phase = 'connect';
    if (!first) message(generation); // Replay the last committed event before hello.
    return reply({ protocol: 1, store, lockedChats: [], account: first ? null : [owner] });
  }
  if (phase === 'connect' && method === 'connect') {
    phase = 'connected';
    reply();
    send({ event: 'connection', state: 'open', user: { id: owner, name: 'Preview Fixture' } });
    if (generation === 1) send({ event: 'chats', seq: 1, chats: [{ id: chat, name: 'Fixture Chat' }] });
    return message(freshSeq);
  }
  if (method === 'ack' && phase !== 'hello') {
    if (params?.seq === 0) mark('heartbeat');
    else if (!pending.delete(params?.seq)) return fail('Unexpected event acknowledgement');
    reply();
    return ready();
  }
  if (phase === 'connected') {
    switch (method) {
      case 'account': return reply({ id: owner, name: 'Preview Fixture' });
      case 'communities': return reply({ communities: [] });
      case 'profilePhoto': return reply({ path: null });
      case 'watch': return reply();
      case 'presence':
        online = true;
        reply();
        return ready();
      case 'shutdown':
        if (!online || pending.size !== 0) return fail('Shutdown before fixture was ready');
        phase = 'stopping';
        return reply(null, () => {
          mark('shutdown');
          process.exit(0);
        });
    }
  }
  fail('Unexpected request for the current fixture phase');
});
