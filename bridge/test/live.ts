/** Talks to the real WhatsApp servers, without an account: a pairing code proves the handshake still works. */
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { start } from './harness.ts';

test('WhatsApp accepts the connection and offers a pairing code', { timeout: 60_000 }, async () => {
  const b = start();
  await b.call('hello', { protocol: 1 });
  await b.call('connect');
  const e = await b.until(x => x.event === 'connection' && x.qr, 45_000);
  assert.ok(e.qr.length > 50);
  await b.clean();
});
