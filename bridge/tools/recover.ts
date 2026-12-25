#!/usr/bin/env node
/**
 * Offline recovery for messages that were stored as unsupported with empty
 * text before the bridge learned to read business templates, interactive
 * messages, comments, polls and responses.
 *
 * Usage:
 *   node bridge/tools/recover.ts <profile-dir> [--apply] [--backup <file>]
 *
 * <profile-dir> is the DAK_DATA/profile directory containing dak.db and
 * bridge.db. There is no implicit default profile. Without --apply this is a
 * dry run: it reads both databases and writes nothing. With --apply it first
 * creates (or verifies, when --backup names an existing file) a logical copy
 * of dak.db, then updates only rows that still match chat+id, are
 * kind='unsupported', have empty text and are not edited, in one transaction.
 * bridge.db is opened read-only. No unread counts, receipts or deleted rows
 * are touched. Output contains aggregate counts only: no paths, chat ids,
 * message ids or text.
 */
import { existsSync, mkdirSync, realpathSync, rmSync, statSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { createHash } from 'node:crypto';
import type { Hash } from 'node:crypto';
import { DatabaseSync, backup } from 'node:sqlite';
import { proto } from 'baileys';
import { body } from '../src/convert.ts';
import type { Body } from '../src/convert.ts';
import type { Kind } from '../src/protocol.ts';

class RecoverError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'RecoverError';
  }
}

export interface CliOptions {
  profile?: string;
  apply: boolean;
  backup?: string;
  help: boolean;
}

export interface RecoverOptions {
  profile: string;
  apply?: boolean;
  backup?: string;
  log?: (line: string) => void;
}

export interface RecoveryReport {
  candidates: number;
  matched: number;
  recoverable: number;
  updated: number;
  missingRaw: number;
  unreadableRaw: number;
  unchanged: number;
  backupVerified: boolean;
  backupPath?: string;
}

interface PlanUpdate {
  chat: string;
  id: string;
  kind: Kind;
  text: string;
}

interface Plan {
  report: RecoveryReport;
  updates: PlanUpdate[];
}

const USAGE = `Usage: node bridge/tools/recover.ts <profile-dir> [--apply] [--backup <file>]

Without --apply, reads only and reports what could be recovered.
--apply creates and verifies a backup of dak.db before changing anything.
--backup <file> chooses the backup destination (an existing matching copy is verified).`;

export function parseArgs(argv: readonly string[]): CliOptions {
  const options: CliOptions = { apply: false, help: false };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]!;
    if (arg === '--help' || arg === '-h') {
      options.help = true;
    } else if (arg === '--apply') {
      options.apply = true;
    } else if (arg === '--backup' || arg === '--profile') {
      const value = argv[++i];
      if (!value) throw new RecoverError(`${arg} needs a path`);
      if (arg === '--backup') options.backup = value;
      else options.profile = value;
    } else if (arg.startsWith('--backup=')) {
      const value = arg.slice('--backup='.length);
      if (!value) throw new RecoverError('--backup needs a path');
      options.backup = value;
    } else if (arg.startsWith('--profile=')) {
      const value = arg.slice('--profile='.length);
      if (!value) throw new RecoverError('--profile needs a path');
      options.profile = value;
    } else if (arg.startsWith('-')) {
      throw new RecoverError(`unknown option: ${arg}`);
    } else if (!options.profile) {
      options.profile = arg;
    } else {
      throw new RecoverError('only one profile path is allowed');
    }
  }
  return options;
}

function quoteIdent(name: string): string {
  return `"${name.replaceAll('"', '""')}"`;
}

function addValue(hash: Hash, value: unknown): void {
  if (value === null || value === undefined) {
    hash.update('null;');
  } else if (typeof value === 'string') {
    hash.update(`s${value.length}:`);
    hash.update(value);
    hash.update(';');
  } else if (typeof value === 'number') {
    hash.update(`d${String(value)};`);
  } else if (typeof value === 'bigint') {
    hash.update(`i${value.toString()};`);
  } else if (value instanceof Uint8Array) {
    hash.update(`b${value.byteLength}:`);
    hash.update(value);
    hash.update(';');
  } else {
    hash.update(`x${String(value)};`);
  }
}

/** Logical database digest: schema, schema version and every row of every user table. */
function fingerprint(path: string): string {
  let db: DatabaseSync | undefined;
  try {
    db = new DatabaseSync(path, { readOnly: true });
    const check = db.prepare('PRAGMA integrity_check').all() as Array<Record<string, unknown>>;
    if (check.length !== 1 || Object.values(check[0] ?? {})[0] !== 'ok') {
      throw new RecoverError('database integrity check failed');
    }
    const versionRow = db.prepare('PRAGMA user_version').get() as Record<string, unknown> | undefined;
    const schema = db.prepare(
      "SELECT type, name, tbl_name, sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name",
    ).all();
    const hash = createHash('sha256');
    hash.update(JSON.stringify({ version: Object.values(versionRow ?? {})[0] ?? 0, schema }));
    const tables = db.prepare(
      "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    ).all() as Array<{ name: string }>;
    for (const { name } of tables) {
      const columns = db.prepare(`PRAGMA table_info(${quoteIdent(name)})`).all() as Array<{ name: string }>;
      const names = columns.map(c => c.name);
      hash.update(`T${name};`);
      if (!names.length) continue;
      const list = names.map(quoteIdent).join(', ');
      const rows = db.prepare(
        `SELECT ${list} FROM ${quoteIdent(name)} ORDER BY ${list}`,
      ).all() as Array<Record<string, unknown>>;
      for (const row of rows) {
        for (const column of names) {
          hash.update(`${column}\0`);
          addValue(hash, row[column]);
        }
        hash.update('\n');
      }
    }
    return hash.digest('hex');
  } catch (e) {
    if (e instanceof RecoverError) throw e;
    throw new RecoverError('database could not be verified');
  } finally {
    db?.close();
  }
}

function locate(profile: string): { profileDir: string; dakPath: string; bridgePath: string } {
  if (!profile.trim()) throw new RecoverError('profile path is required');
  const profileDir = resolve(profile);
  let stat;
  try {
    stat = statSync(profileDir);
  } catch {
    throw new RecoverError('profile directory does not exist');
  }
  if (!stat.isDirectory()) throw new RecoverError('profile path is not a directory');
  const dakPath = join(profileDir, 'dak.db');
  const bridgePath = join(profileDir, 'bridge.db');
  for (const [name, path] of [['dak.db', dakPath], ['bridge.db', bridgePath]] as const) {
    let fileStat;
    try {
      fileStat = statSync(path);
    } catch {
      throw new RecoverError(`${name} is missing from profile`);
    }
    if (!fileStat.isFile()) throw new RecoverError(`${name} is not a file`);
  }
  return { profileDir, dakPath, bridgePath };
}

function plan(dakPath: string, bridgePath: string): Plan {
  const report: RecoveryReport = {
    candidates: 0,
    matched: 0,
    recoverable: 0,
    updated: 0,
    missingRaw: 0,
    unreadableRaw: 0,
    unchanged: 0,
    backupVerified: false,
  };
  const updates: PlanUpdate[] = [];
  let bridge: DatabaseSync | undefined;
  let dak: DatabaseSync | undefined;
  try {
    bridge = new DatabaseSync(bridgePath, { readOnly: true });
    dak = new DatabaseSync(dakPath, { readOnly: true });
    const candidates = dak.prepare(
      "SELECT chat, id FROM messages WHERE kind = 'unsupported' AND text = '' AND edited = 0 ORDER BY chat, id",
    ).all() as Array<{ chat: string; id: string }>;
    const getRaw = bridge.prepare('SELECT body FROM raw WHERE chat = ? AND id = ?');
    for (const { chat, id } of candidates) {
      report.candidates++;
      const raw = getRaw.get(chat, id) as { body?: unknown } | undefined;
      if (!raw || !(raw.body instanceof Uint8Array)) {
        report.missingRaw++;
        continue;
      }
      report.matched++;
      let info: proto.IWebMessageInfo;
      try {
        info = proto.WebMessageInfo.decode(raw.body);
      } catch {
        report.unreadableRaw++;
        continue;
      }
      if (!info.message) {
        report.unreadableRaw++;
        continue;
      }
      let converted: Body | undefined;
      try {
        converted = body(info.message);
      } catch {
        report.unreadableRaw++;
        continue;
      }
      if (!converted || converted.kind === 'unsupported' || converted.kind === 'deleted'
        || (converted.kind === 'text' && converted.text.trim() === '')) {
        report.unchanged++;
        continue;
      }
      updates.push({ chat, id, kind: converted.kind, text: converted.text });
    }
    report.recoverable = updates.length;
    return { report, updates };
  } catch (e) {
    if (e instanceof RecoverError) throw e;
    throw new RecoverError('could not read profile databases');
  } finally {
    try { dak?.close(); } catch { /* ignore */ }
    try { bridge?.close(); } catch { /* ignore */ }
  }
}

async function createVerifiedBackup(dakPath: string, dest: string, sourcePrint: string): Promise<void> {
  const existed = existsSync(dest);
  try {
    const source = new DatabaseSync(dakPath, { readOnly: true });
    try {
      await backup(source, dest);
    } finally {
      source.close();
    }
    let copyPrint: string;
    try {
      copyPrint = fingerprint(dest);
    } catch {
      throw new RecoverError('backup verification failed');
    }
    if (copyPrint !== sourcePrint) throw new RecoverError('backup verification failed');
  } catch (e) {
    if (!existed) {
      try { rmSync(dest, { force: true }); } catch { /* ignore */ }
    }
    if (e instanceof RecoverError) throw e;
    throw new RecoverError('could not create verified backup');
  }
}

async function ensureBackup(
  profileDir: string, dakPath: string, bridgePath: string, requested: string | undefined,
): Promise<string> {
  const sourcePrint = fingerprint(dakPath);
  if (requested) {
    const dest = resolve(requested);
    let destReal = dest;
    if (existsSync(dest)) {
      let stat;
      let real: string;
      try {
        stat = statSync(dest);
        real = realpathSync(dest);
      } catch {
        throw new RecoverError('backup path cannot be read');
      }
      if (!stat.isFile()) throw new RecoverError('backup path is not a file');
      destReal = real;
      let dakReal = dakPath;
      let bridgeReal = bridgePath;
      try { dakReal = realpathSync(dakPath); } catch { /* keep resolved path */ }
      try { bridgeReal = realpathSync(bridgePath); } catch { /* keep resolved path */ }
      if (destReal === dakReal || destReal === bridgeReal) {
        throw new RecoverError('backup path must differ from the profile databases');
      }
      let copyPrint: string;
      try {
        copyPrint = fingerprint(destReal);
      } catch {
        throw new RecoverError('backup verification failed');
      }
      if (copyPrint !== sourcePrint) throw new RecoverError('backup verification failed');
      return destReal;
    }
    if (dest === dakPath || dest === bridgePath) {
      throw new RecoverError('backup path must differ from the profile databases');
    }
    try { mkdirSync(dirname(dest), { recursive: true }); } catch { throw new RecoverError('backup directory cannot be created'); }
    await createVerifiedBackup(dakPath, dest, sourcePrint);
    return dest;
  }
  const stamp = new Date().toISOString().replace(/[-:.TZ]/g, '');
  let dest = join(profileDir, `dak.db.backup-${stamp}`);
  for (let n = 1; existsSync(dest); n++) dest = join(profileDir, `dak.db.backup-${stamp}-${n}`);
  await createVerifiedBackup(dakPath, dest, sourcePrint);
  return dest;
}

function applyPlan(dakPath: string, updates: readonly PlanUpdate[]): number {
  const db = new DatabaseSync(dakPath);
  try {
    db.exec('PRAGMA busy_timeout = 5000');
    db.exec('BEGIN IMMEDIATE');
    try {
      const update = db.prepare(
        "UPDATE messages SET kind = ?, text = ? WHERE chat = ? AND id = ? AND kind = 'unsupported' AND text = '' AND edited = 0",
      );
      let changed = 0;
      for (const item of updates) {
        const result = update.run(item.kind, item.text, item.chat, item.id);
        if (Number(result.changes) !== 1) throw new RecoverError('database changed during recovery');
        changed += Number(result.changes);
      }
      db.exec('COMMIT');
      return changed;
    } catch (e) {
      try { db.exec('ROLLBACK'); } catch { /* ignore */ }
      throw e;
    }
  } catch (e) {
    if (e instanceof RecoverError) throw e;
    throw new RecoverError('could not update dak.db');
  } finally {
    db.close();
  }
}

function summary(report: RecoveryReport, applied: boolean): string {
  const parts = [
    `${report.candidates} unsupported empty message(s) found`,
    `${report.matched} matched raw`,
    `${report.recoverable} recoverable`,
    `${report.missingRaw} missing raw`,
    `${report.unreadableRaw} unreadable`,
    `${report.unchanged} unchanged`,
  ];
  if (applied) {
    const backupNote = report.backupVerified ? '; verified backup created' : '';
    return `applied: ${report.updated} recovered${backupNote}; ${parts.join(', ')}`;
  }
  return `dry run: no changes written (use --apply to write); ${parts.join(', ')}`;
}

export async function recover(options: RecoverOptions): Promise<RecoveryReport> {
  const log = options.log ?? console.log;
  const { profileDir, dakPath, bridgePath } = locate(options.profile);
  const result = plan(dakPath, bridgePath);
  const report = result.report;
  if (!options.apply) {
    log(summary(report, false));
    return report;
  }
  if (result.updates.length > 0) {
    const backupPath = await ensureBackup(profileDir, dakPath, bridgePath, options.backup);
    report.backupVerified = true;
    report.backupPath = backupPath;
    report.updated = applyPlan(dakPath, result.updates);
    log(summary(report, true));
  } else {
    log('nothing to recover; no changes written');
  }
  return report;
}

function safeMessage(e: unknown): string {
  return e instanceof RecoverError ? e.message : 'recovery failed';
}

async function main(argv: readonly string[]): Promise<number> {
  let options: CliOptions;
  try {
    options = parseArgs(argv);
  } catch (e) {
    console.error(`error: ${safeMessage(e)}`);
    return 1;
  }
  if (options.help) {
    console.log(USAGE);
    return 0;
  }
  if (!options.profile) {
    console.error('error: profile path is required');
    console.error(USAGE);
    return 1;
  }
  try {
    await recover({ profile: options.profile, apply: options.apply, backup: options.backup });
    return 0;
  } catch (e) {
    console.error(`error: ${safeMessage(e)}`);
    return 1;
  }
}

const invoked = process.argv[1]
  ? import.meta.url === pathToFileURL(resolve(process.argv[1])).href
  : false;
if (invoked) {
  main(process.argv.slice(2)).then(code => { process.exitCode = code; });
}

export { USAGE };
