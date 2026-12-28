# Update signatures

The desktop preview verifies `checksums.txt.sig`, a raw 64-byte Ed25519
signature over the exact bytes of `checksums.txt`, before parsing checksums or
downloading a package. The trusted 32-byte public key is committed at
`desktop/assets/update-public-key.hex` (64 lowercase hexadecimal characters and
a trailing newline) and embedded as `publisher_key` in
`desktop/src/updates.rs` for
[fastframe-update](https://github.com/crmne/fastframe/tree/v0.20.0/crates/fastframe-update).
Missing, truncated, malformed, or wrong-key signatures fail closed. There is
no unsigned fallback, no runtime key override, and no key fetched from the
release being verified.

The release manifests use the same format as ZapFast:
`<lowercase-sha256><two spaces><filename>\n` in sorted filename order, with LF
line endings, UTF-8 without BOM, and a trailing newline. `checksums.txt.sig` is
the raw 64-byte Ed25519 signature (not hex or base64, no newline).

## Signing helper

`packaging/sign-update.mjs` uses only Node.js 26 built-ins:

```powershell
# CI: key supplied as a protected environment secret (PEM contents)
$env:WHATS_RS_UPDATE_SIGNING_KEY = ... # injected from the GitHub environment secret
node packaging/sign-update.mjs dist\release

# Local: key file outside the repository
node packaging/sign-update.mjs dist\release `
  --key-file "$env:LOCALAPPDATA\whats-rs\update-signing-key.pem"
```

Options:

- `<artifact-dir>` (required): flat release directory. All regular files are
  hashed except `checksums.txt` and `checksums.txt.sig`, which are excluded and
  rewritten. Subdirectories, symlinks, and filenames containing whitespace or
  path separators are rejected so the manifest stays unambiguous.
- `--key-file <path>`: Ed25519 PKCS#8 PEM private key file. Takes precedence
  over the environment.
- `--key-env <name>`: environment variable holding either the PEM contents or a
  path to the PEM file. Default: `WHATS_RS_UPDATE_SIGNING_KEY`. The fallback
  `WHATS_RS_UPDATE_SIGNING_KEY_FILE` is also accepted when `--key-file` and the
  main variable are unset.
- `--public-key <value>`: committed public key hex file or 64 hex digits.
  Default: `desktop/assets/update-public-key.hex`. The helper refuses to sign
  unless the private key's derived public key matches this committed key.

The helper writes both files, then reads them back and verifies the signature
against the public key before exiting `0`. Any missing key, key mismatch,
missing/empty artifact directory, unsupported entry, write error, or
verification failure exits nonzero without printing key material.

Tests: `node --test packaging/sign-update.test.mjs` (uses disposable keys and
temporary directories; no real key or repository data).

## CI workflow integration

The release workflow's final publish job runs in the protected GitHub
environment **`desktop-release`** and reads the secret
**`WHATS_RS_UPDATE_SIGNING_KEY`** (an Ed25519 PKCS#8 PEM private key). Restrict
the environment to `v*` tags and require maintainer review; only that final
job should receive the secret, never pull-request or build jobs. In that job,
after downloading/assembling `dist/release` and re-running
`packaging/verify-desktop-release.ps1`, the workflow runs a signing step before upload:

```yaml
- name: Sign update manifest
  shell: pwsh
  env:
    WHATS_RS_UPDATE_SIGNING_KEY: ${{ secrets.WHATS_RS_UPDATE_SIGNING_KEY }}
  run: node packaging/sign-update.mjs dist/release
```

then upload `checksums.txt` and `checksums.txt.sig` with the release assets.
`--key-env WHATS_RS_UPDATE_SIGNING_KEY` can also be passed explicitly. Never
enable shell tracing in that step, never echo the secret, and never write the
private key into the workspace. The job must fail closed if the secret is
missing; do not publish a release with an unsigned or stale manifest. The
existing verification script and release checks should run before signing;
`sign-update.mjs` generates the same manifest deterministically from the
directory contents.

The publish job in `.github/workflows/desktop-release.yml` now runs this
signing step before `gh release create`, verifies the resulting signature with
`packaging/verify-desktop-release.ps1 -RequireSignature`, and fails closed when
the secret is missing. Build-job and `workflow_dispatch` dry-run artifacts
remain unsigned and internal. No release tag has been pushed or published yet,
so no signed release asset exists until the first successful tagged run; do not
describe local or dry-run artifacts as signed. The installer and executable
still have no Authenticode signature.

## Key custody and rotation

A fresh keypair was generated for whats-rs; never reuse ZapFast's public keys
or private key. Keep the private key outside the checkout in protected storage
and a password manager or encrypted offline backup. On the development machine
used to create it, it is stored at
`%LOCALAPPDATA%\whats-rs\update-signing-key.pem`; do not commit, copy into the
repository, paste into an issue, or print it. GitHub does not permit retrieving
an uploaded secret, so loss of the only copy is unrecoverable for installed
clients.

`additional_publisher_keys` is currently empty (`&[]`). For planned rotation,
first ship a release whose embedded config trusts both the old and new public
keys, keep signing with the old key until enough clients have updated, then
switch the signing secret and keep the old public key listed while older
versions remain. Never simply replace the secret in place: already-installed
clients only trust keys embedded in their own binary. To prepare, generate the
next keypair offline, store the public key in a committed next-key file, and
reference it from `additional_publisher_keys`.

If the key is lost or compromised, stop publishing automatic updates, revoke
the environment secret, investigate affected builds, and publish a manually
verified installer with a newly embedded key. Old clients cannot safely
discover a replacement trust root from unsigned release metadata. These update
signatures are separate from Authenticode code signing or GitHub artifact
attestations, which do not replace the updater's publisher-signature check.
