// A stand-in bridge that misbehaves on request. argv: data folder, behaviour.
import { appendFileSync, existsSync, writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
const [dir, mode] = process.argv.slice(2);
const first = !existsSync(`${dir}/ran`);
writeFileSync(`${dir}/ran`, '1');
const say = o => process.stdout.write(`${JSON.stringify(o)}\n`);
const msg = n => ({ event: 'messages', seq: n, origin: 'live', messages: [{ id: `m${n}`, chat: '1@s.whatsapp.net', sender: '1@s.whatsapp.net', fromMe: false, ts: n, kind: 'text', text: `${n}`, status: 3 }] });
createInterface({ input: process.stdin }).on('line', l => {
  const { id, method, params } = JSON.parse(l);
  appendFileSync(`${dir}/calls`, `${JSON.stringify([method, params])}\n`);
  if (mode === 'hang' && first) return;
  if (method === 'hello') {
    say({ id, ok: { protocol: 1, store: 's', baileys: '0.0.0' } });
    console.log('noise from a library');
    say({ event: 'fromTheFuture', seq: 1 });
    for (let n = 2; n < 6; n++) say(msg(n));
    return;
  }
  if (method === 'connect') { say({ id, ok: null }); return say({ event: 'connection', state: 'open', user: { id: 'me@s.whatsapp.net' } }) }
  if (method === 'send') {
    if (mode === 'crash' && first) process.exit(1);
    if (params.text === 'bad') return say({ id, error: 'not-acceptable' });
    return say({ id, ok: { ts: 1 } });
  }
  say({ id, ok: null });
  if (method === 'shutdown') process.exit(0);
}).on('close', () => process.exit(0));
