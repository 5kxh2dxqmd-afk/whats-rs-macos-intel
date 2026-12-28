import type { SocketConfig } from 'baileys';

type ILogger = SocketConfig['logger'];

type Level = 'info' | 'warn' | 'error';

const MAX_DETAIL = 160;
const SECRET_WORDS = /\b(?:bearer|token|secret|password|passwd|authorization|cookie|credential|api[_-]?key)\b/i;
const URL = /[a-z][a-z0-9+.-]*:\/\/|\bwww\./i;
const UNSAFE_CHARS = /[\p{Cc}\p{Cf}\p{Cs}\u2028\u2029]/u;
const OPAQUE_TOKEN = /[a-z0-9_+/=-]{24,}/i;

type ErrorWithStatus = Error & {
  isBoom?: unknown;
  statusCode?: unknown;
  output?: { statusCode?: unknown };
};

function statusCode(error: Error): number | undefined {
  const candidate = error as ErrorWithStatus;
  for (const value of [candidate.output?.statusCode, candidate.statusCode]) {
    if (typeof value === 'number' && Number.isInteger(value) && value >= 100 && value <= 599) return value;
  }
  return undefined;
}

function safeName(error: Error): string {
  const name = typeof error.name === 'string' ? error.name : '';
  if (!/^[A-Za-z][A-Za-z0-9_.-]{0,39}$/.test(name)) return 'Error';
  const boom = (error as ErrorWithStatus).isBoom === true;
  return boom && (name === 'Error' || name === 'Boom') ? 'Boom' : name;
}

/** Fixed errors are useful in logs; anything that could carry identifiers, URLs or message data is not. */
function safeMessage(message: string): string | undefined {
  const text = message.trim();
  if (!text || [...text].length > MAX_DETAIL) return undefined;
  if (text.includes('@')) return undefined;
  if (URL.test(text)) return undefined;
  if (/\d{6,}/.test(text)) return undefined;
  if (UNSAFE_CHARS.test(text)) return undefined;
  if (SECRET_WORDS.test(text)) return undefined;
  if (OPAQUE_TOKEN.test(text)) return undefined;
  // Local file paths can name a person's account or folder.
  if (/[A-Za-z]:[\\/]/.test(text)) return undefined;
  return text;
}

function describeError(error: unknown): string {
  if (!(error instanceof Error)) return 'operation failed';
  const name = safeName(error);
  const status = statusCode(error);
  const message = safeMessage(error.message) ?? 'operation failed';
  return `${name}${status === undefined ? '' : ` (status ${status})`}: ${message}`;
}

/** Diagnostics go to stderr, which the app keeps in a log file. Never pass message content here. */
export function log(level: Level, what: string, error?: unknown) {
  const why = error == null ? '' : `: ${describeError(error)}`;
  process.stderr.write(`${level} ${what}${why}\n`);
}

const quiet = () => {};
export const waLogger: ILogger = { level: 'silent', child: () => waLogger, trace: quiet, debug: quiet, info: quiet, warn: quiet, error: quiet };
