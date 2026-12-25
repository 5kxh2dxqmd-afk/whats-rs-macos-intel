import { spawn } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';

/** Runs the built bundle the way the app does. */
export function start(dir = mkdtempSync(join(tmpdir(), 'dak-'))) {
  const child = spawn(process.execPath, ['dist/bridge.mjs', dir], { stdio: ['pipe', 'pipe', 'pipe'] });
  const waiting = new Map<number, { ok: (v: any) => void; no: (e: Error) => void }>();
  const events: any[] = [];
  const watchers = new Set<() => void>();
  let stderr = '';
  child.stderr.on('data', d => { stderr += d });
  createInterface({ input: child.stdout }).on('line', line => {
    const m = JSON.parse(line);
    if (m.event) { events.push(m); watchers.forEach(w => w()); return }
    const w = waiting.get(m.id);
    waiting.delete(m.id);
    m.error ? w?.no(new Error(m.error)) : w?.ok(m.ok);
  });
  let next = 1;
  const exited = new Promise<number | null>(r => child.on('exit', code => {
    for (const w of waiting.values()) w.no(new Error(`bridge exited with ${code}; stderr: ${stderr.slice(-1500)}`));
    waiting.clear();
    r(code);
  }));
  return {
    dir, child, events, exited, stderr: () => stderr,
    call: (method: string, params: object = {}) => new Promise<any>((ok, no) => {
      waiting.set(next, { ok, no });
      child.stdin.write(`${JSON.stringify({ id: next++, method, params })}\n`);
    }),
    until: (match: (e: any) => boolean, ms: number) => new Promise<any>((ok, no) => {
      const check = () => { const e = events.find(match); if (e) { clearTimeout(t); watchers.delete(check); ok(e) } };
      const t = setTimeout(() => { watchers.delete(check); no(new Error(`timed out; stderr: ${stderr}`)) }, ms);
      watchers.add(check);
      check();
    }),
    clean: async () => { child.stdin.end(); await exited; rmSync(dir, { recursive: true, force: true }) },
  };
}
