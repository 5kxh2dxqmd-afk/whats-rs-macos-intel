import manifest from './package.json' with { type: 'json' };
import lock from './package-lock.json' with { type: 'json' };

const pinned = manifest.dependencies.baileys;
const locked = lock.packages['node_modules/baileys'].version;
const response = await fetch('https://registry.npmjs.org/baileys/latest', {
  signal: AbortSignal.timeout(20000),
});
if (!response.ok) throw new Error(`npm registry unavailable: HTTP ${response.status}`);
const { version } = await response.json();
if (!/^\d+\.\d+\.\d+$/.test(version)) throw new Error('Unexpected Baileys version from npm');
console.log(`Baileys: pinned ${pinned}, locked ${locked}, published ${version}`);
if (version !== pinned || locked !== pinned) {
  console.error(`Review https://baileys.wiki/release-notes/v${version.replaceAll('.', '-')}`);
  console.error(`https://github.com/WhiskeySockets/Baileys/releases/tag/v${version}`);
  console.error('Review API coverage and security changes in docs/BAILEYS.md before updating the pin and lockfile.');
  process.exitCode = 1;
}
