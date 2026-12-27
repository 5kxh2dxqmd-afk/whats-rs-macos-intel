import assert from 'node:assert/strict';
import { test } from 'node:test';
import { start } from './harness.ts';

test('handshake, errors and clean exit', async () => {
  const b = start();
  const hello = await b.call('hello', { protocol: 1 });
  assert.equal(hello.protocol, 1);
  assert.match(hello.baileys, /^\d+\.\d+\.\d+/);
  await assert.rejects(b.call('nope'), /unknown method/);
  await assert.rejects(b.call('send', { chat: 'x', id: '1', text: 'x' }), /offline/);
  const target = { chat: '101@s.whatsapp.net', id: 'M1' };
  await assert.rejects(b.call('fetchHistory', target), /history anchor not found/);
  await assert.rejects(b.call('sendPoll', { ...target, question: 'When?', options: ['Now', 'Later'], selectableCount: 1 }), /offline/);
  await assert.rejects(b.call('votePoll', { ...target, selected: [0] }), /poll not found/);
  await assert.rejects(b.call('pollResults', target), /poll not found/);
  await assert.rejects(b.call('sendLocation', { ...target, latitude: 0, longitude: 0 }), /offline/);
  b.child.stdin.write('not json\n');
  assert.equal((await b.call('ack', { seq: 0 })), null);
  await b.call('shutdown');
  assert.equal(await b.exited, 0);
});

test('an app that disappears takes the bridge with it', async () => {
  const b = start();
  await b.call('hello', { protocol: 1 });
  b.child.stdin.end();
  assert.equal(await b.exited, 0);
});

test('a mismatched app is refused', async () => {
  const b = start();
  await assert.rejects(b.call('hello', { protocol: 999 }), /protocol 1 required/);
  await b.clean();
});
