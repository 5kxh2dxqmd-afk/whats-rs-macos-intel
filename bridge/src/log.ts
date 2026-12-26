import type { SocketConfig } from 'baileys';

type ILogger = SocketConfig['logger'];

type Level = 'info' | 'warn' | 'error';
/** Diagnostics go to stderr, which the app keeps in a log file. Never pass message content here. */
export function log(level: Level, what: string, error?: unknown) {
  // Error messages may contain complete signed URLs, JIDs and session data.
  const why = error instanceof Error ? ': operation failed' : '';
  process.stderr.write(`${level} ${what}${why}\n`);
}

const quiet = () => {};
export const waLogger: ILogger = { level: 'silent', child: () => waLogger, trace: quiet, debug: quiet, info: quiet, warn: quiet, error: quiet };
