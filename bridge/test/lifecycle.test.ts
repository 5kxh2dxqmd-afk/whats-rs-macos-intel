import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { existsSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, test } from 'node:test';
import { defaultReconnectPolicy, DisconnectReason, useSqliteAuthState } from 'baileys';
import type { ReconnectContext, WASocket } from 'baileys';
import { Store } from '../src/store.ts';
import { reconnectDelay, WhatsApp } from '../src/wa.ts';

const ME = '919800000009@s.whatsapp.net';
const PEER = '919800000001@s.whatsapp.net';
const GROUP = '120363000000000001@g.us';

const boom = (code: number, msg = `closed ${code}`) => Object.assign(new Error(msg), { output: { statusCode: code } });

const closeUpdate = (code: number, msg: string, initiatedBy: 'local' | 'server' | 'transport' = 'server') => ({
  connection: 'close' as const,
  lastDisconnect: { error: boom(code, msg), date: new Date(), initiatedBy },
});

const context = (over: Partial<ReconnectContext> = {}): ReconnectContext => ({
  error: undefined,
  statusCode: DisconnectReason.connectionLost,
  initiatedBy: 'transport',
  attempt: 1,
  isLoggedIn: true,
  ...over,
});

const deferred = () => {
  let resolve!: () => void;
  const promise = new Promise<void>(r => { resolve = r; });
  return { promise, resolve };
};

const tick = () => new Promise<void>(r => setImmediate(r));

function numericDelay(c: ReconnectContext): number {
  const delay = reconnectDelay(c);
  assert.equal(typeof delay, 'number', JSON.stringify(c));
  return delay as number;
}

async function until(condition: () => boolean) {
  // By the clock: file work takes many more turns on a slow disk.
  for (const end = performance.now() + 5_000; performance.now() < end;) {
    if (condition()) return;
    await tick();
  }
  throw new Error('condition not reached');
}

class FakeSocket extends EventEmitter {
  status = 'open';
  user: { id?: string; lid?: string; name?: string } | undefined = { id: ME, name: 'Me' };
  ev = this;
  destroyCalls = 0;
  logoutCalls = 0;
  connectCalls = 0;
  destroyGate?: Promise<void>;
  destroyError?: Error;
  logoutError?: Error;
  groupFetchAllParticipating: () => Promise<Record<string, unknown>> = async () => ({});

  getStatus() { return this.status; }

  async destroy() {
    const call = ++this.destroyCalls;
    if (this.destroyGate) await this.destroyGate;
    if (this.destroyError) throw this.destroyError;
    this.status = 'destroyed';
    // Like Baileys, destroy() ends with a local close for this socket only.
    if (call === 1) this.emit('connection.update', closeUpdate(DisconnectReason.connectionClosed, 'Socket destroyed', 'local'));
  }

  async logout() {
    this.logoutCalls++;
    if (this.logoutError) throw this.logoutError;
  }

  async connect() {
    this.connectCalls++;
    this.status = 'connecting';
  }

  async requestPairingCode() { return 'SYNTHETIC'; }
}

let dir: string, store: Store, live: any[], wa: WhatsApp;

beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), 'dak-lifecycle-'));
  store = new Store(join(dir, 'bridge.db'));
  live = [];
  wa = new WhatsApp(dir, store, e => live.push(e), () => {});
});

afterEach(async () => {
  await wa.close();
  store.close();
  rmSync(dir, { recursive: true, force: true });
});

function attach(sock = new FakeSocket()) {
  wa.attach(sock as unknown as WASocket, async () => {});
  return sock;
}

function seedStore() {
  store.push({ event: 'chatGone', chat: PEER });
}

function seedSession() {
  for (const suffix of ['', '-wal', '-shm']) writeFileSync(join(dir, `session.db${suffix}`), 'synthetic');
}

function sessionFiles() {
  return ['', '-wal', '-shm'].filter(suffix => existsSync(join(dir, `session.db${suffix}`)));
}

test('reconnectDelay matches 7.3.0 rules and bounds pre-pair transient retries', () => {
  // 7.3.0 defaultReconnectPolicy in the installed package.
  assert.equal(defaultReconnectPolicy(context({ statusCode: DisconnectReason.restartRequired, isLoggedIn: false })), 0);
  for (const statusCode of [401, 403, 411, 440]) {
    assert.equal(defaultReconnectPolicy(context({ statusCode })), false);
    assert.equal(reconnectDelay(context({ statusCode, isLoggedIn: true })), false);
    assert.equal(reconnectDelay(context({ statusCode, isLoggedIn: false })), false);
  }
  assert.equal(defaultReconnectPolicy(context({ statusCode: 408, isLoggedIn: false })), false);
  assert.equal(reconnectDelay(context({ statusCode: DisconnectReason.restartRequired, isLoggedIn: false })), 0);

  for (const statusCode of [408, 428, 500, 503]) {
    for (const isLoggedIn of [true, false]) {
      const first = numericDelay(context({ statusCode, isLoggedIn, attempt: 1 }));
      assert.ok(first >= 1000 && first <= 1249, `${statusCode}/${isLoggedIn}: ${first}`);
    }
  }

  // No automatic retry for local closes, even when retryable.
  assert.equal(reconnectDelay(context({ statusCode: 428, initiatedBy: 'local' })), false);
  assert.equal(typeof reconnectDelay(context({ statusCode: 428, initiatedBy: 'server' })), 'number');

  // An unpaired socket backs off for transient drops, then stops at attempt 20.
  const late = numericDelay(context({ statusCode: 503, isLoggedIn: false, attempt: 19 }));
  assert.ok(late >= 30000 && late <= 30249);
  assert.equal(reconnectDelay(context({ statusCode: 503, isLoggedIn: false, attempt: 20 })), false);
});

test('515 restartRequired is silent and does not touch the session', async () => {
  const s = attach();
  seedStore();
  seedSession();
  s.emit('connection.update', closeUpdate(515, 'restart after pairing', 'server'));
  await tick();
  assert.deepEqual(live, []);
  assert.equal(s.destroyCalls, 0);
  assert.equal(store.pending(0).length, 1);
  assert.deepEqual(sessionFiles(), ['', '-wal', '-shm']);
});

test('403, 411 and 440 stop and report while preserving auth and stored events', async () => {
  seedStore();
  seedSession();
  for (const [code, state] of [[403, 'offline'], [411, 'offline'], [440, 'replaced']] as const) {
    const s = attach();
    live.length = 0;
    s.emit('connection.update', closeUpdate(code, `closed ${code}`, 'server'));
    await tick();
    assert.equal(s.destroyCalls, 0, `code ${code}`);
    assert.equal(store.pending(0).length, 1, `code ${code}`);
    assert.deepEqual(sessionFiles(), ['', '-wal', '-shm'], `code ${code}`);
    assert.deepEqual(live, [{ event: 'connection', state, detail: `closed ${code}` }], `code ${code}`);
  }
});

test('401 deletes the session and queued events, then reports unlinked once', async () => {
  const s = attach();
  seedStore();
  seedSession();
  const gate = deferred();
  s.destroyGate = gate.promise;
  s.emit('connection.update', closeUpdate(401, 'logged out', 'server'));
  await tick();
  assert.equal(s.destroyCalls, 1);
  assert.deepEqual(live, []);
  gate.resolve();
  await until(() => live.length === 1);
  assert.deepEqual(live, [{ event: 'connection', state: 'unlinked' }]);
  assert.equal(store.pending(0).length, 0);
  assert.deepEqual(sessionFiles(), []);
});

test('duplicate 401 closes and a concurrent logout share one cleanup', async () => {
  const s = attach();
  seedStore();
  seedSession();
  const gate = deferred();
  s.destroyGate = gate.promise;
  s.emit('connection.update', closeUpdate(401, 'logged out', 'server'));
  s.emit('connection.update', closeUpdate(401, 'logged out again', 'server'));
  const loggingOut = wa.logout();
  await tick();
  assert.equal(s.destroyCalls, 1);
  assert.deepEqual(live, []);
  gate.resolve();
  await loggingOut;
  await until(() => live.length === 1);
  assert.deepEqual(live, [{ event: 'connection', state: 'unlinked' }]);
  assert.equal(s.destroyCalls, 1);
  assert.equal(store.pending(0).length, 0);
  assert.deepEqual(sessionFiles(), []);
});

test('logout deletes once even if the socket emits its local 401 afterwards', async () => {
  const s = attach();
  seedStore();
  seedSession();
  setImmediate(() => s.emit('connection.update', closeUpdate(401, 'Intentional Logout', 'local')));
  await wa.logout();
  await tick();
  assert.equal(s.logoutCalls, 1);
  assert.equal(s.destroyCalls, 1);
  assert.deepEqual(live, [{ event: 'connection', state: 'unlinked' }]);
  assert.equal(store.pending(0).length, 0);
  assert.deepEqual(sessionFiles(), []);
});

test('preview unlink preserves the session on offline and rejected requests', async () => {
  const s = attach();
  seedStore();
  seedSession();
  const files = sessionFiles();
  const pending = store.pending(0);
  s.status = 'closed';
  await assert.rejects(wa.logout(true), /Reconnect/);
  s.status = 'open';
  s.logout = async () => { throw new Error('refused'); };
  await assert.rejects(wa.logout(true), /refused/);
  assert.equal(s.destroyCalls, 0);
  assert.deepEqual(sessionFiles(), files);
  assert.deepEqual(store.pending(0), pending);
  assert.deepEqual(live, []);
});

test('logout on a closed socket still clears the local session once', async () => {
  const s = attach();
  s.status = 'closed';
  seedStore();
  seedSession();
  await wa.logout();
  assert.equal(s.logoutCalls, 0);
  assert.equal(s.destroyCalls, 1);
  assert.deepEqual(live, [{ event: 'connection', state: 'unlinked' }]);
  assert.equal(store.pending(0).length, 0);
  assert.deepEqual(sessionFiles(), []);
});

test('408, 428, 500 and 503 report offline while preserving the session and events', async () => {
  seedStore();
  seedSession();
  for (const code of [408, 428, 500, 503]) {
    const s = attach();
    live.length = 0;
    s.emit('connection.update', closeUpdate(code, `drop ${code}`, 'transport'));
    await tick();
    assert.equal(s.destroyCalls, 0, `code ${code}`);
    assert.deepEqual(live, [{ event: 'connection', state: 'offline', detail: `drop ${code}` }], `code ${code}`);
    assert.equal(store.pending(0).length, 1, `code ${code}`);
    assert.deepEqual(sessionFiles(), ['', '-wal', '-shm'], `code ${code}`);
  }
});

test('events from a replaced socket cannot close or wipe the current session', async () => {
  const old = attach();
  const current = attach();
  seedStore();
  seedSession();
  old.emit('connection.update', closeUpdate(401, 'old logged out', 'server'));
  await tick();
  assert.equal(old.destroyCalls, 0);
  assert.equal(current.destroyCalls, 0);
  assert.deepEqual(live, []);
  assert.equal(store.pending(0).length, 1);
  assert.deepEqual(sessionFiles(), ['', '-wal', '-shm']);
  current.emit('connection.update', closeUpdate(440, 'taken over', 'server'));
  await tick();
  assert.deepEqual(live, [{ event: 'connection', state: 'replaced', detail: 'taken over' }]);
});

test('creds.update saves through the SQLite auth store', async () => {
  const auth = await useSqliteAuthState({ dbPath: join(dir, 'session.db'), driver: 'node:sqlite' });
  const s = new FakeSocket();
  wa.attach(s as unknown as WASocket, auth.saveCreds);
  auth.state.creds.me = { id: ME, name: 'Synthetic' };
  s.emit('creds.update', auth.state.creds);
  await tick();
  auth.close();

  const reopened = await useSqliteAuthState({ dbPath: join(dir, 'session.db'), driver: 'node:sqlite' });
  assert.equal(reopened.state.creds.me?.id, ME);
  assert.equal(reopened.state.creds.me?.name, 'Synthetic');
  reopened.close();
});

test('a live account that disagrees with the saved proof cannot replace or wipe it', async () => {
  const dbPath = join(dir, 'session.db');
  const auth = await useSqliteAuthState({ dbPath, driver: 'node:sqlite' });
  auth.state.creds.me = { id: ME, name: 'Synthetic' };
  await auth.saveCreds();
  auth.close();
  assert.deepEqual(await wa.accountProof(), [ME]);
  seedStore();

  const sock = new FakeSocket();
  sock.user = { id: PEER };
  let saves = 0;
  wa.attach(sock as unknown as WASocket, async () => { saves++; });
  sock.emit('connection.update', { connection: 'open' });
  sock.emit('creds.update', {});
  sock.emit('connection.update', closeUpdate(401, 'logged out', 'server'));
  await wa.close();
  assert.deepEqual(live, [{ event: 'connection', state: 'open' }]);
  assert.equal(saves, 0);
  assert.equal(store.pending(0).length, 1);
  const reopened = await useSqliteAuthState({ dbPath, driver: 'node:sqlite' });
  try {
    assert.equal(reopened.state.creds.me?.id, ME);
  } finally {
    reopened.close();
  }
});

test('creds.update from a replaced socket is ignored', async () => {
  const saves: string[] = [];
  const old = new FakeSocket();
  const current = new FakeSocket();
  wa.attach(old as unknown as WASocket, async () => { saves.push('old'); });
  wa.attach(current as unknown as WASocket, async () => { saves.push('current'); });
  old.emit('creds.update', {});
  current.emit('creds.update', {});
  await tick();
  assert.deepEqual(saves, ['current']);
});

test('close releases the socket and ignores close events that arrive afterwards', async () => {
  const s = attach();
  seedStore();
  seedSession();
  await wa.close();
  assert.equal(s.destroyCalls, 1);
  s.emit('connection.update', closeUpdate(401, 'late logged out', 'server'));
  await tick();
  assert.deepEqual(live, []);
  assert.equal(store.pending(0).length, 1);
  assert.deepEqual(sessionFiles(), ['', '-wal', '-shm']);
  assert.equal(s.destroyCalls, 1);
  await assert.rejects(wa.connect(), /offline/);
});

test('close is shared and waits for an in-flight unlink cleanup', async () => {
  const s = attach();
  seedStore();
  seedSession();
  const gate = deferred();
  s.destroyGate = gate.promise;
  s.emit('connection.update', closeUpdate(401, 'logged out', 'server'));
  await tick();
  let firstClosed = false, secondClosed = false;
  const first = wa.close().then(() => { firstClosed = true; });
  const second = wa.close().then(() => { secondClosed = true; });
  await tick();
  assert.deepEqual([firstClosed, secondClosed], [false, false]);
  gate.resolve();
  await Promise.all([first, second]);
  assert.deepEqual([firstClosed, secondClosed], [true, true]);
  assert.equal(s.destroyCalls, 1);
  assert.deepEqual(live, [{ event: 'connection', state: 'unlinked' }]);
  assert.deepEqual(sessionFiles(), []);
});

test('unlink resets learned business names and the default disappearing timer', async () => {
  const s = attach();
  (s as any).updateDefaultDisappearingMode = async () => {};
  await wa.setTimer({ seconds: 86400 });
  const businessMessage = () => ({
    key: { remoteJid: PEER, id: 'BIZ1', fromMe: false },
    message: { conversation: 'hello' },
    messageTimestamp: 10,
    verifiedBizName: 'Synthetic Business',
  });
  s.emit('messages.upsert', { messages: [businessMessage()], type: 'notify' });
  await tick();
  assert.ok(store.pending(0).some(e => e.event === 'chats' && e.chats[0]?.name === 'Synthetic Business'));

  s.emit('connection.update', closeUpdate(401, 'logged out', 'server'));
  await until(() => live.some(e => e.state === 'unlinked'));
  live.length = 0;

  const next = attach();
  Object.assign(next, {
    updateDefaultDisappearingMode: async () => {},
    fetchPrivacySettings: async () => ({}),
    fetchDisappearingDuration: async () => undefined,
    getUsername: async () => ({ username: 'synthetic' }),
    executeUSyncQuery: async () => ({ list: [], sideList: [] }),
  });
  next.emit('messages.upsert', { messages: [businessMessage()], type: 'notify' });
  await tick();
  assert.ok(
    store.pending(0).some(e => e.event === 'chats' && e.chats[0]?.name === 'Synthetic Business'),
    'a business name learned before unlink is emitted again for the fresh session',
  );
  assert.equal((await wa.account()).timer, 0);
});

test('a group fetch that finishes after unlink cannot write into the wiped store', async () => {
  const s = attach();
  const gate = deferred();
  s.groupFetchAllParticipating = async () => {
    await gate.promise;
    return { [GROUP]: { id: GROUP, subject: 'Synthetic group' } };
  };
  s.emit('connection.update', { connection: 'open' });
  await tick();
  s.emit('connection.update', closeUpdate(401, 'logged out', 'server'));
  await until(() => live.some(e => e.state === 'unlinked'));
  gate.resolve();
  await tick();
  await tick();
  assert.deepEqual(store.pending(0), []);
  assert.deepEqual(live.map(e => e.state), ['open', 'unlinked']);
});
