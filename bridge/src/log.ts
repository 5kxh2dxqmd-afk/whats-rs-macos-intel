import type { SocketConfig } from 'baileys';

type ILogger = SocketConfig['logger'];

type Level = 'info' | 'warn' | 'error';
/** Diagnostics go to stderr, which the app keeps in a log file. Never pass message content here. */
export function log(level: Level, what: string, error?: unknown) {
  const why = error instanceof Error ? `: ${error.message}` : '';
  process.stderr.write(`${level} ${what}${why}\n`);
}

const say = (level: Level) => (obj: unknown, msg?: string) => {
  // Baileys attaches whole stanzas to its logs. Keep the sentence and the error, drop the rest.
  const e = obj as { err?: unknown; error?: unknown } | null;
  log(level, `wa ${typeof obj === 'string' ? obj : (msg ?? '')}`, e && typeof e === 'object' ? (e.err ?? e.error) : undefined);
};
const quiet = () => {};
export const waLogger: ILogger = { level: 'warn', child: () => waLogger, trace: quiet, debug: quiet, info: quiet, warn: say('warn'), error: say('error') };
