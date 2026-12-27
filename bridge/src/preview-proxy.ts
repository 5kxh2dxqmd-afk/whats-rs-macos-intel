import { Agent } from 'node:https';
import type { AgentOptions } from 'node:https';

export const PREVIEW_PROXY_MODE = 'http-connect-v1';
export const PREVIEW_PROXY_NODE = '26.3.1';
export const PREVIEW_PROXY_BAILEYS = '7.3.1';

/** The packaged Node runtime was audited for explicit HTTPS CONNECT agents.
 * Older runtimes may silently ignore the proxyEnv option. */
export function previewProxyAgent(endpoint: unknown, nodeVersion = process.versions.node): Agent {
  if (nodeVersion !== PREVIEW_PROXY_NODE) throw new Error(`The preview proxy requires Node.js ${PREVIEW_PROXY_NODE}.`);
  const invalid = () => new Error('Use an HTTP CONNECT proxy address without credentials.');
  if (typeof endpoint !== 'string' || /[\u0000-\u001f\u007f]/.test(endpoint)
    || !/^http:\/\/[^\s/@?#\\]+\/?$/.test(endpoint)) throw invalid();
  let url: URL;
  try { url = new URL(endpoint); } catch { throw invalid(); }
  if (url.protocol !== 'http:' || !url.hostname || url.username || url.password
    || url.port === '0' || url.pathname !== '/' || url.search || url.hash) throw invalid();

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
