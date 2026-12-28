#!/usr/bin/env node
// Generates and signs checksums.txt / checksums.txt.sig for desktop updates.
//
// Usage:
//   node packaging/sign-update.mjs <artifact-dir> [options]
//
// Options:
//   --key-file <path>       Ed25519 PKCS#8 PEM private key file.
//   --key-env <name>        Environment variable holding the PEM key or a path
//                           to it (default: WHATS_RS_UPDATE_SIGNING_KEY).
//   --public-key <value>    Embedded public key hex file or 64 hex digits
//                           (default: desktop/assets/update-public-key.hex).
//
// The artifact directory is hashed as a flat set of regular files. Existing
// checksums.txt and checksums.txt.sig are excluded and rewritten. The manifest
// is sorted by file name and signed as the exact UTF-8 bytes written here.

import {
  createHash,
  createPrivateKey,
  createPublicKey,
  sign,
  verify,
} from "node:crypto";
import {
  createReadStream,
  existsSync,
  readFileSync,
  readdirSync,
  statSync,
  writeFileSync,
} from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const MANIFEST_NAME = "checksums.txt";
const SIGNATURE_NAME = "checksums.txt.sig";
const DEFAULT_KEY_ENV = "WHATS_RS_UPDATE_SIGNING_KEY";
const DEFAULT_PUBLIC_KEY = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
  "desktop",
  "assets",
  "update-public-key.hex",
);
// A raw Ed25519 public key wrapped in the SubjectPublicKeyInfo DER prefix.
const ED25519_SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

function usage() {
  return [
    "Usage: node packaging/sign-update.mjs <artifact-dir> [options]",
    "",
    "Options:",
    "  --key-file <path>     Ed25519 PKCS#8 PEM private key file",
    `  --key-env <name>      Environment variable with the PEM or key path (default: ${DEFAULT_KEY_ENV})`,
    "  --public-key <value>  Public key hex file or 64 hex digits",
    "  -h, --help            Show this help",
  ].join("\n");
}

function optionValue(argv, index, option) {
  const arg = argv[index];
  const inline = arg.startsWith(`${option}=`)
    ? arg.slice(option.length + 1)
    : null;
  if (inline !== null) {
    if (inline === "") {
      throw new Error(`${option} needs a value`);
    }
    return { value: inline, next: index };
  }
  const value = argv[index + 1];
  if (value === undefined || value.startsWith("--")) {
    throw new Error(`${option} needs a value`);
  }
  return { value, next: index + 1 };
}

function parseArguments(argv) {
  let directory;
  let keyFile;
  let keyEnv = DEFAULT_KEY_ENV;
  let publicKey;
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--help" || arg === "-h") {
      console.log(usage());
      process.exit(0);
    }
    if (arg === "--key-file" || arg.startsWith("--key-file=")) {
      const parsed = optionValue(argv, index, "--key-file");
      keyFile = parsed.value;
      index = parsed.next;
    } else if (arg === "--key-env" || arg.startsWith("--key-env=")) {
      const parsed = optionValue(argv, index, "--key-env");
      keyEnv = parsed.value;
      index = parsed.next;
    } else if (arg === "--public-key" || arg.startsWith("--public-key=")) {
      const parsed = optionValue(argv, index, "--public-key");
      publicKey = parsed.value;
      index = parsed.next;
    } else if (arg.startsWith("-")) {
      throw new Error(`unknown option: ${arg}`);
    } else if (directory === undefined) {
      directory = arg;
    } else {
      throw new Error(`unexpected argument: ${arg}`);
    }
  }
  if (directory === undefined) {
    throw new Error(`missing artifact directory\n\n${usage()}`);
  }
  if (keyFile === undefined && keyEnv === "") {
    throw new Error("--key-env cannot be empty");
  }
  return { directory, keyFile, keyEnv, publicKey };
}

function loadPublicKey(value) {
  const source =
    (value ?? process.env.WHATS_RS_UPDATE_PUBLIC_KEY ?? "").trim() ||
    DEFAULT_PUBLIC_KEY;
  let encoded = source;
  if (!/^[0-9a-fA-F]{64}$/.test(source)) {
    const resolved = path.resolve(source);
    if (!existsSync(resolved) || !statSync(resolved).isFile()) {
      throw new Error(`public key file is missing: ${resolved}`);
    }
    encoded = readFileSync(resolved, "utf8").trim();
  }
  if (!/^[0-9a-fA-F]{64}$/.test(encoded)) {
    throw new Error("the public key must be 64 hexadecimal characters");
  }
  const raw = Buffer.from(encoded, "hex");
  return {
    raw,
    key: createPublicKey({
      key: Buffer.concat([ED25519_SPKI_PREFIX, raw]),
      format: "der",
      type: "spki",
    }),
  };
}

function loadPrivateKey(keyFile, keyEnv) {
  if (keyFile !== undefined) {
    return readFileSync(path.resolve(keyFile), "utf8");
  }
  const keyFileEnv = process.env.WHATS_RS_UPDATE_SIGNING_KEY_FILE;
  if (keyFileEnv !== undefined && keyFileEnv.trim() !== "") {
    return readFileSync(path.resolve(keyFileEnv.trim()), "utf8");
  }
  const value = process.env[keyEnv];
  if (value === undefined || value.trim() === "") {
    throw new Error(
      `missing private key: set ${keyEnv}, set WHATS_RS_UPDATE_SIGNING_KEY_FILE, or pass --key-file`,
    );
  }
  if (value.includes("-----BEGIN")) {
    return value;
  }
  const asFile = path.resolve(value.trim());
  if (existsSync(asFile) && statSync(asFile).isFile()) {
    return readFileSync(asFile, "utf8");
  }
  throw new Error(
    `${keyEnv} must contain an Ed25519 PKCS#8 PEM private key or a path to one`,
  );
}

function parsePrivateKey(pem) {
  let key;
  try {
    key = createPrivateKey(pem);
  } catch {
    // Never echo the key material or the parser's input in the error.
    throw new Error("could not parse the Ed25519 private key (expected PKCS#8 PEM)");
  }
  if (key.asymmetricKeyType !== "ed25519") {
    throw new Error("the update signing key must be Ed25519");
  }
  return key;
}

function collectArtifacts(directory) {
  if (!existsSync(directory) || !statSync(directory).isDirectory()) {
    throw new Error(`artifact directory is missing: ${directory}`);
  }
  const names = [];
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    if (entry.name === MANIFEST_NAME || entry.name === SIGNATURE_NAME) {
      continue;
    }
    if (!entry.isFile()) {
      throw new Error(`artifact directory contains a non-file entry: ${entry.name}`);
    }
    if (/\s/.test(entry.name) || /[\\/]/.test(entry.name)) {
      throw new Error(`artifact name cannot contain whitespace or path separators: ${entry.name}`);
    }
    names.push(entry.name);
  }
  names.sort((left, right) => (left < right ? -1 : left > right ? 1 : 0));
  if (names.length === 0) {
    throw new Error("artifact directory has no release files to sign");
  }
  return names;
}

function sha256File(file) {
  return new Promise((resolve, reject) => {
    const hash = createHash("sha256");
    const stream = createReadStream(file);
    stream.on("data", (chunk) => hash.update(chunk));
    stream.on("error", reject);
    stream.on("end", () => resolve(hash.digest("hex")));
  });
}

async function main() {
  const options = parseArguments(process.argv.slice(2));
  const directory = path.resolve(options.directory);
  const { raw: publicRaw, key: publicKey } = loadPublicKey(options.publicKey);
  const privateKey = parsePrivateKey(loadPrivateKey(options.keyFile, options.keyEnv));

  const derived = createPublicKey(privateKey).export({ format: "der", type: "spki" });
  const derivedRaw = derived.subarray(derived.length - 32);
  if (!derivedRaw.equals(publicRaw)) {
    throw new Error("the private key does not match the embedded public key");
  }

  const names = collectArtifacts(directory);
  const lines = [];
  for (const name of names) {
    const digest = await sha256File(path.join(directory, name));
    lines.push(`${digest}  ${name}\n`);
  }
  const manifest = Buffer.from(lines.join(""), "utf8");
  const signature = sign(null, manifest, privateKey);
  if (signature.length !== 64) {
    throw new Error("Ed25519 signing did not produce a 64-byte signature");
  }
  if (!verify(null, manifest, publicKey, signature)) {
    throw new Error("generated update signature did not verify");
  }

  const manifestPath = path.join(directory, MANIFEST_NAME);
  const signaturePath = path.join(directory, SIGNATURE_NAME);
  writeFileSync(manifestPath, manifest);
  writeFileSync(signaturePath, signature);

  const writtenManifest = readFileSync(manifestPath);
  const writtenSignature = readFileSync(signaturePath);
  if (
    !writtenManifest.equals(manifest) ||
    writtenSignature.length !== 64 ||
    !writtenSignature.equals(signature) ||
    !verify(null, writtenManifest, publicKey, writtenSignature)
  ) {
    throw new Error("written update signature did not verify");
  }

  console.log(
    `Signed ${names.length} artifact${names.length === 1 ? "" : "s"} in ${directory}`,
  );
  console.log(`Wrote ${manifestPath}`);
  console.log(`Wrote ${signaturePath} (64-byte Ed25519 signature verified)`);
}

try {
  await main();
} catch (error) {
  console.error(`sign-update: ${error instanceof Error ? error.message : String(error)}`);
  process.exitCode = 1;
}
