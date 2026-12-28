import assert from 'node:assert/strict';
import { test } from 'node:test';
import { log } from '../src/log.ts';

function capture(level: 'info' | 'warn' | 'error', what: string, error?: unknown): string {
  let out = '';
  const original = process.stderr.write;
  process.stderr.write = ((chunk: string | Uint8Array) => {
    out += String(chunk);
    return true;
  }) as typeof process.stderr.write;
  try {
    log(level, what, error);
  } finally {
    process.stderr.write = original;
  }
  return out;
}

test('useful fixed errors keep their name, status and plain message', () => {
  assert.equal(capture('warn', 'send failed', new Error('offline')), 'warn send failed: Error: offline\n');
  assert.equal(
    capture('warn', 'send failed', new Error('WhatsApp did not confirm the message.')),
    'warn send failed: Error: WhatsApp did not confirm the message.\n',
  );
  const statusError = Object.assign(new Error('rate over limit'), { output: { statusCode: 428 } });
  assert.equal(
    capture('warn', 'send failed', statusError),
    'warn send failed: Error (status 428): rate over limit\n',
  );
  const boom = Object.assign(new Error('Too Many Requests'), { isBoom: true, output: { statusCode: 429 } });
  assert.equal(
    capture('warn', 'send failed', boom),
    'warn send failed: Boom (status 429): Too Many Requests\n',
  );
  assert.equal(
    capture('error', 'unhandled', Object.assign(new Error('socket closed'), { statusCode: 503 })),
    'error unhandled: Error (status 503): socket closed\n',
  );
  assert.equal(capture('info', 'ready'), 'info ready\n');
});

test('JIDs, URLs, tokens and phone numbers are omitted while failure context remains', () => {
  const sensitive = [
    'No session found for 15550002222@s.whatsapp.net',
    'HTTP request to https://mmg.whatsapp.net/v/t62?token=SECRET failed',
    'media download from https://media.example.test/a/b?token=SECRET could not finish',
    'authentication token=SECRET-TOKEN-VALUE was rejected',
    'Bearer SECRETTOKENVALUE1234567890 is not valid',
    'phone 15550001111 is not on WhatsApp',
    'account 1234567890 is unknown',
    'opaque 0123456789abcdefghijklmnop is invalid',
  ];
  const leaks = [
    '15550002222',
    's.whatsapp.net',
    'https://',
    'mmg.whatsapp.net',
    'media.example.test',
    'SECRET',
    '15550001111',
    '1234567890',
    '0123456789abcdefghijklmnop',
  ];
  for (const error of sensitive) {
    const line = capture('warn', 'send failed', new Error(error));
    assert.match(line, /^warn send failed: Error: operation failed\n$/);
    for (const leak of leaks) assert.equal(line.includes(leak), false, `${error} leaked ${leak}: ${line}`);
  }
});

test('unsafe text and invalid status details never reach the log', () => {
  for (const message of [
    'line one\nline two',
    'line one\rline two',
    'bell \u0007 ring',
    'bidi \u202e text',
    'x'.repeat(161),
    'C:\\Users\\owner\\secret.txt',
  ]) {
    const line = capture('warn', 'send failed', new Error(message));
    assert.equal(line, 'warn send failed: Error: operation failed\n', message);
  }
  const withBadStatus = Object.assign(new Error('15550002222@s.whatsapp.net'), {
    output: { statusCode: 999 },
  });
  assert.equal(capture('warn', 'send failed', withBadStatus), 'warn send failed: Error: operation failed\n');
  assert.equal(
    capture('warn', 'send failed', Object.assign(new Error('rate over limit'), { statusCode: 428 })),
    'warn send failed: Error (status 428): rate over limit\n',
  );
  assert.equal(capture('warn', 'send failed', 'secret@example.test'), 'warn send failed: operation failed\n');
});

test('safe messages at the length bound are kept and overlong ones are dropped', () => {
  const atBound = 'safe detail '.repeat(13).trim();
  assert.ok(atBound.length <= 160);
  assert.equal(capture('warn', 'send failed', new Error(atBound)), `warn send failed: Error: ${atBound}\n`);
  const overBound = `${atBound} plus more words`;
  assert.ok(overBound.length > 160);
  assert.equal(capture('warn', 'send failed', new Error(overBound)), 'warn send failed: Error: operation failed\n');
});
