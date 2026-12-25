import { DatabaseSync } from 'node:sqlite';
import { randomUUID } from 'node:crypto';
import type { DurableEvent } from './protocol.ts';

/**
 * Bridge-side state: events the app has not confirmed yet, and the original
 * encoded messages, which replies, downloads and WhatsApp's retry requests need.
 */
export class Store {
  /** Names this numbering of events. A new file means a new numbering. */
  readonly id: string;
  #db: DatabaseSync;
  #push; #ack; #pending; #putRaw; #getRaw; #getRawAny; #putAlias; #getAlias; #last;

  constructor(path: string) {
    this.#db = new DatabaseSync(path);
    this.#db.exec(`
      PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000; PRAGMA cache_size = -1024;
      CREATE TABLE IF NOT EXISTS outbox (seq INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL);
      CREATE TABLE IF NOT EXISTS raw (chat TEXT NOT NULL, id TEXT NOT NULL, ts INTEGER NOT NULL, body BLOB NOT NULL, PRIMARY KEY (chat, id)) WITHOUT ROWID;
      CREATE INDEX IF NOT EXISTS raw_id ON raw (id);
      CREATE INDEX IF NOT EXISTS raw_ts ON raw (chat, ts);
      CREATE TABLE IF NOT EXISTS identity (id TEXT NOT NULL);
      CREATE TABLE IF NOT EXISTS done (task TEXT PRIMARY KEY) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS alias (lid TEXT PRIMARY KEY, pn TEXT NOT NULL) WITHOUT ROWID;`);
    if (!this.#db.prepare('SELECT id FROM identity').get()) this.#db.prepare('INSERT INTO identity VALUES (?)').run(randomUUID());
    this.id = (this.#db.prepare('SELECT id FROM identity').get() as { id: string }).id;
    const p = (sql: string) => this.#db.prepare(sql);
    this.#push = p('INSERT INTO outbox (body) VALUES (?)');
    this.#ack = p('DELETE FROM outbox WHERE seq <= ?');
    this.#pending = p('SELECT seq, body FROM outbox WHERE seq > ? ORDER BY seq LIMIT 50');
    this.#putRaw = p('INSERT INTO raw (chat, id, ts, body) VALUES (?, ?, ?, ?) ON CONFLICT DO UPDATE SET body = excluded.body, ts = excluded.ts');
    this.#getRaw = p('SELECT body FROM raw WHERE chat = ? AND id = ?');
    this.#getRawAny = p('SELECT body FROM raw WHERE id = ? LIMIT 1');
    this.#putAlias = p('INSERT INTO alias VALUES (?, ?) ON CONFLICT DO UPDATE SET pn = excluded.pn WHERE pn <> excluded.pn');
    this.#getAlias = p('SELECT pn FROM alias WHERE lid = ?');
    this.#last = p('SELECT body FROM raw WHERE chat = ? ORDER BY ts DESC LIMIT 1');
  }

  transaction<T>(run: () => T): T {
    this.#db.exec('BEGIN IMMEDIATE');
    try {
      const out = run();
      this.#db.exec('COMMIT');
      return out;
    } catch (e) {
      this.#db.exec('ROLLBACK');
      throw e;
    }
  }

  push(event: DurableEvent): number { return Number(this.#push.run(JSON.stringify(event)).lastInsertRowid) }
  ack(seq: number) { this.#ack.run(seq) }

  /** Unconfirmed events after `seq`, a page at a time. */
  pending(after: number): (DurableEvent & { seq: number })[] {
    return (this.#pending.all(after) as { seq: number; body: string }[]).map(r => ({ ...JSON.parse(r.body), seq: r.seq }));
  }

  putRaw(chat: string, id: string, ts: number, body: Uint8Array) { this.#putRaw.run(chat, id, ts, body) }
  getRaw(chat: string, id: string): Uint8Array | undefined {
    const row = (this.#getRaw.get(chat, id) ?? this.#getRawAny.get(id)) as { body: Uint8Array } | undefined;
    return row?.body;
  }
  lastRaw(chat: string): Uint8Array | undefined { return (this.#last.get(chat) as { body: Uint8Array } | undefined)?.body }

  /** One-time work already finished for this account. */
  isDone(task: string): boolean { return !!this.#db.prepare('SELECT 1 FROM done WHERE task = ?').get(task) }
  setDone(task: string) { this.#db.prepare('INSERT OR IGNORE INTO done VALUES (?)').run(task) }
  /** Stored messages of every one-to-one chat. */
  *directRaw(): Generator<{ chat: string; body: Uint8Array }> {
    yield* this.#db.prepare("SELECT chat, body FROM raw WHERE chat NOT LIKE '%@g.us' ORDER BY ts").iterate() as Iterable<{ chat: string; body: Uint8Array }>;
  }

  /** Returns true when this mapping is new. */
  putAlias(lid: string, pn: string): boolean {
    const moved = Number(this.#putAlias.run(lid, pn).changes) > 0;
    if (moved) this.#db.prepare('UPDATE OR REPLACE raw SET chat = ? WHERE chat = ?').run(pn, lid);
    return moved;
  }
  alias(lid: string): string | undefined { return (this.#getAlias.get(lid) as { pn: string } | undefined)?.pn }

  wipe() { this.#db.exec('DELETE FROM outbox; DELETE FROM raw; DELETE FROM alias; DELETE FROM done;') }
  close() { this.#db.close() }
}
