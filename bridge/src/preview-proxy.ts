import { Agent } from 'node:https';
import type { AgentOptions } from 'node:https';

export const PREVIEW_PROXY_MODE = 'http-connect-v1';

/** The packaged Node runtime was audited for explicit HTTPS CONNECT agents.
 * Older runtimes may silently ignore the proxyEnv option. */
export function previewProxyAgent(endpoint: unknown, nodeVersion = process.versions.node): Agent {
  if (nodeVersion !== '26.3.1') throw new Error('The preview proxy requires Node.js 26.3.1.');
  const invalid = () => new Error('Use an HTTP CONNECT proxy address without credentials.');
  if (typeof endpoint !== 'string' || !/^http:\/\/[^\s/@?#\\]+\/?$/.test(endpoint)) throw invalid();
  let url: URL;
  try { url = new URL(endpoint); } catch { throw invalid(); }
  if (!url.hostname || url.port === '0') throw invalid();

  // A private environment, with no inherited NO_PROXY or other bypass.
  // Use this HTTPS agent for WSS and HTTPS only; HTTP redirects fail instead
  // of switching to an unproxied agent. No proxy credentials enter Node.
  // The pinned Node typings precede this option; the runtime guard above does not.
  const options: AgentOptions & { proxyEnv: { HTTPS_PROXY: string; NO_PROXY: string } } = {
    proxyEnv: { HTTPS_PROXY: url.origin, NO_PROXY: '' },
    rejectUnauthorized: true,
    timeout: 20_000,
  };
  return new Agent(options);
}
