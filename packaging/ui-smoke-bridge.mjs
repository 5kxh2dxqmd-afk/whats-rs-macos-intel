// Deterministic offline fake bridge for packaging/ui-smoke.ps1.
//
// argv[2] is the isolated DAK_DATA directory supplied by the engine. The mode
// comes from DAK_SMOKE_MODE:
//   history  - connect as an open linked session and send synthetic history
//   offline  - connect as an offline linked session, sending no history
//
// Every request is appended to <DAK_DATA>/smoke-calls.log so the smoke can
// assert handshake, acknowledgements, reads and clean shutdown.
import { appendFileSync } from 'node:fs';
import { join } from 'node:path';
import { createInterface } from 'node:readline';

const dir = process.argv[2];
if (!dir) {
  process.stderr.write('ui-smoke-bridge: missing data directory\n');
  process.exit(2);
}
const mode = process.env.DAK_SMOKE_MODE || 'offline';
const calls = join(dir, 'smoke-calls.log');
const log = (name, detail) => appendFileSync(calls, `${JSON.stringify([name, detail])}\n`);
const say = (value) => process.stdout.write(`${JSON.stringify(value)}\n`);

const ME = '919800000000@s.whatsapp.net';
const SHORT = '919800000001@s.whatsapp.net';
const LONG = '919800000002@s.whatsapp.net';
const UNREAD = '919800000003@s.whatsapp.net';
const SHORT_NAME = 'Aarav Short';
const LONG_NAME = 'Meera Long';
const UNREAD_NAME = 'Kiran Unread';

log('spawn', { mode, pid: process.pid });

function historyEvents() {
  const base = Math.floor(Date.now() / 1000) - 50_000;
  const events = [
    {
      event: 'contacts',
      contacts: [
        { id: SHORT, name: SHORT_NAME },
        { id: LONG, name: LONG_NAME },
        { id: UNREAD, name: UNREAD_NAME },
      ],
    },
    {
      event: 'chats',
      chats: [
        { id: SHORT, ts: base + 400, unread: 0 },
        { id: LONG, ts: base + 500, unread: 1 },
        { id: UNREAD, ts: base + 450, unread: 2 },
      ],
    },
  ];
  const batch = (messages) => events.push({ event: 'messages', origin: 'history', messages });
  for (let i = 1; i <= 4; i++) {
    const fromMe = i % 3 === 0;
    batch([{
      id: `short-${String(i).padStart(3, '0')}`,
      chat: SHORT,
      sender: fromMe ? ME : SHORT,
      senderName: fromMe ? 'Smoke Tester' : SHORT_NAME,
      fromMe,
      ts: base + 100 + i,
      kind: 'text',
      text: `short message ${i}`,
      status: 3,
    }]);
  }
  for (let start = 1; start <= 180; start += 60) {
    const messages = [];
    for (let i = start; i < start + 60; i++) {
      const fromMe = i % 4 === 0;
      const text = i % 17 === 0
        ? `long message ${String(i).padStart(3, '0')} — this is a deliberately longer line so the bubble wraps across more than one line in the thread.`
        : i % 29 === 0
          ? `long message ${String(i).padStart(3, '0')}\n(a second line)`
          : `long message ${String(i).padStart(3, '0')}`;
      messages.push({
        id: `long-${String(i).padStart(3, '0')}`,
        chat: LONG,
        sender: fromMe ? ME : LONG,
        senderName: fromMe ? 'Smoke Tester' : LONG_NAME,
        fromMe,
        ts: base + 600 + i,
        kind: 'text',
        text,
        status: 3,
      });
    }
    batch(messages);
  }
  batch([1, 2, 3].map((i) => ({
    id: `unread-${String(i).padStart(3, '0')}`,
    chat: UNREAD,
    sender: UNREAD,
    senderName: UNREAD_NAME,
    fromMe: false,
    ts: base + 460 + i,
    kind: 'text',
    text: `unread message ${i}`,
    status: 3,
  })));
  return events;
}

let seq = 0;
function emitMode() {
  if (mode === 'history') {
    say({ event: 'connection', state: 'open', user: { id: ME, name: 'Smoke Tester' } });
    for (const event of historyEvents()) {
      seq += 1;
      say({ ...event, seq });
    }
    say({ event: 'history', progress: 100 });
    return;
  }
  // Offline linked: the persisted profile already has meta "me"; the event
  // still mirrors what Baileys sends for an unconnected registered session.
  say({ event: 'connection', state: 'offline', user: { id: ME, name: 'Smoke Tester' } });
}

const rl = createInterface({ input: process.stdin, crlfDelay: Infinity });
rl.on('line', (line) => {
  let msg;
  try { msg = JSON.parse(line); } catch { return; }
  const { id, method, params } = msg;
  log(method, params ?? null);
  if (method === 'hello') {
    say({ id, ok: { protocol: 1, store: 'ui-smoke-store-v1', bridge: 'ui-smoke', baileys: '0.0.0-smoke', node: process.version } });
    return;
  }
  if (method === 'connect') {
    say({ id, ok: null });
    emitMode();
    return;
  }
  if (method === 'shutdown') {
    process.stdout.write(`${JSON.stringify({ id, ok: null })}\n`, () => process.exit(0));
    return;
  }
  if (method === 'send' || method === 'sendFile') {
    say({ id, ok: { ts: Math.floor(Date.now() / 1000) } });
    return;
  }
  if (method === 'pair') {
    say({ id, ok: { code: 'SMOKE-1234' } });
    return;
  }
  if (method === 'download') {
    say({ id, error: 'offline in ui smoke' });
    return;
  }
  if (method === 'profilePhoto') {
    say({ id, ok: { path: null } });
    return;
  }
  say({ id, ok: null });
});
rl.on('close', () => process.exit(0));
