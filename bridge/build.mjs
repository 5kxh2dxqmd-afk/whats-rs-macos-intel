import { cpSync, existsSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { mkdtempSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { createRequire } from 'node:module';
import { build } from 'esbuild';

const json = p => JSON.parse(readFileSync(p, 'utf8'));
const require = createRequire(import.meta.url);
rmSync('dist', { recursive: true, force: true });
const result = await build({
  entryPoints: ['src/main.ts'],
  outfile: 'dist/bridge.mjs',
  bundle: true, minify: true, platform: 'node', format: 'esm', target: 'node22', metafile: true, legalComments: 'none',
  // Optional Baileys peers: image and link-preview helpers the app does not use.
  external: ['jimp', 'sharp', 'link-preview-js', 'audio-decode', 'better-sqlite3', 'bufferutil', 'utf-8-validate'],
  banner: { js: "import{createRequire as __cr}from'node:module';import{fileURLToPath as __fu}from'node:url';import{dirname as __dn}from'node:path';const require=__cr(import.meta.url),__filename=__fu(import.meta.url),__dirname=__dn(__filename);" },
  define: { BAILEYS_VERSION: JSON.stringify(json('node_modules/baileys/package.json').version), BRIDGE_VERSION: JSON.stringify(json('package.json').version) },
});
const [out] = Object.values(result.metafile.outputs);
console.log(`bridge.mjs ${(out.bytes / 1e6).toFixed(2)} MB`);

// Some packages load .wasm files from a folder next to their code. Keep those folders next to the bundle.
const folders = new Set(Object.keys(result.metafile.inputs).map(dirname));
for (const f of folders) for (const sub of existsSync(f) ? readdirSync(f, { withFileTypes: true }) : []) {
  if (sub.isDirectory() && readdirSync(join(f, sub.name)).some(x => x.endsWith('.wasm'))) cpSync(join(f, sub.name), join('dist', sub.name), { recursive: true });
}

// A bundle can build and still not start. Prove that it does.
const dir = mkdtempSync(join(tmpdir(), 'dak-build-'));
const run = spawnSync(process.execPath, ['dist/bridge.mjs', dir], { input: '{"id":1,"method":"hello","params":{"protocol":1}}\n', timeout: 20_000, encoding: 'utf8' });
rmSync(dir, { recursive: true, force: true });
if (run.status !== 0 || !run.stdout.includes('"baileys"')) {
  console.error(run.stderr.slice(-2000));
  throw new Error('the built bridge does not start');
}
console.log(run.stdout.trim());
