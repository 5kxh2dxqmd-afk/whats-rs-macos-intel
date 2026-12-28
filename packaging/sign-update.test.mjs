// Tests for packaging/sign-update.mjs with disposable keys and fixtures.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  createHash,
  createPublicKey,
  generateKeyPairSync,
  verify,
} from "node:crypto";
import {
  mkdtempSync,
  mkdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const script = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "sign-update.mjs",
);
const SPKI_PREFIX = Buffer.from("302a300506032b6570032100", "hex");

function fixture() {
  const root = mkdtempSync(path.join(os.tmpdir(), "whats-rs sign update "));
  const artifacts = path.join(root, "dist");
  mkdirSync(artifacts);
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const der = publicKey.export({ format: "der", type: "spki" });
  const raw = der.subarray(der.length - 32);
  const publicHex = raw.toString("hex");
  const publicFile = path.join(root, "update-public-key.hex");
  const privateFile = path.join(root, "update-signing-key.pem");
  writeFileSync(publicFile, `${publicHex}\n`);
  writeFileSync(privateFile, privateKey.export({ format: "pem", type: "pkcs8" }));
  writeFileSync(path.join(artifacts, "z-overlay.zip"), "overlay");
  writeFileSync(path.join(artifacts, "a-app.exe"), "installer");
  writeFileSync(path.join(artifacts, "m-notes.txt"), "notes");
  // Existing outputs must be excluded from the manifest and replaced.
  writeFileSync(path.join(artifacts, "checksums.txt"), "stale\n");
  writeFileSync(path.join(artifacts, "checksums.txt.sig"), "stale");
  return { root, artifacts, publicKey, publicHex, publicFile, privateFile };
}

function run(directory, args, env = {}) {
  return spawnSync(process.execPath, [script, directory, ...args], {
    encoding: "utf8",
    env: { ...process.env, ...env },
  });
}

test("signs a sorted manifest and verifies the raw Ed25519 signature", () => {
  const data = fixture();
  try {
    const result = run(data.artifacts, [
      "--key-file",
      data.privateFile,
      "--public-key",
      data.publicFile,
    ]);
    assert.equal(result.status, 0, result.stderr);
    const manifest = readFileSync(path.join(data.artifacts, "checksums.txt"));
    const expected = ["a-app.exe", "m-notes.txt", "z-overlay.zip"]
      .map((name) => {
        const digest = createHash("sha256")
          .update(readFileSync(path.join(data.artifacts, name)))
          .digest("hex");
        return `${digest}  ${name}\n`;
      })
      .join("");
    assert.equal(manifest.toString("utf8"), expected);
    const signature = readFileSync(path.join(data.artifacts, "checksums.txt.sig"));
    assert.equal(signature.length, 64);
    const key = createPublicKey({
      key: Buffer.concat([SPKI_PREFIX, Buffer.from(data.publicHex, "hex")]),
      format: "der",
      type: "spki",
    });
    assert.equal(verify(null, manifest, key, signature), true);
    // Re-running is deterministic and excludes its previous outputs.
    const again = run(data.artifacts, [
      "--key-file",
      data.privateFile,
      "--public-key",
      data.publicHex,
    ]);
    assert.equal(again.status, 0, again.stderr);
    assert.deepEqual(readFileSync(path.join(data.artifacts, "checksums.txt")), manifest);
    assert.deepEqual(
      readFileSync(path.join(data.artifacts, "checksums.txt.sig")),
      signature,
    );
  } finally {
    rmSync(data.root, { recursive: true, force: true });
  }
});

test("accepts the private key PEM from the CI environment variable", () => {
  const data = fixture();
  try {
    const pem = readFileSync(data.privateFile, "utf8");
    const result = run(
      data.artifacts,
      ["--public-key", data.publicHex],
      { WHATS_RS_UPDATE_SIGNING_KEY: pem },
    );
    assert.equal(result.status, 0, result.stderr);
    assert.equal(
      readFileSync(path.join(data.artifacts, "checksums.txt.sig")).length,
      64,
    );
    assert.equal(result.stderr, "");
  } finally {
    rmSync(data.root, { recursive: true, force: true });
  }
});

test("accepts a private key path in the environment and custom env name", () => {
  const data = fixture();
  try {
    const byPath = run(
      data.artifacts,
      ["--public-key", data.publicFile],
      { WHATS_RS_UPDATE_SIGNING_KEY: data.privateFile },
    );
    assert.equal(byPath.status, 0, byPath.stderr);
    const custom = run(
      data.artifacts,
      ["--key-env", "FIXTURE_UPDATE_KEY", "--public-key", data.publicFile],
      { FIXTURE_UPDATE_KEY: readFileSync(data.privateFile, "utf8") },
    );
    assert.equal(custom.status, 0, custom.stderr);
  } finally {
    rmSync(data.root, { recursive: true, force: true });
  }
});

test("fails closed on a mismatched key without changing the manifest", () => {
  const data = fixture();
  try {
    const other = generateKeyPairSync("ed25519").privateKey.export({
      format: "pem",
      type: "pkcs8",
    });
    const otherFile = path.join(data.root, "other.pem");
    writeFileSync(otherFile, other);
    const before = readFileSync(path.join(data.artifacts, "checksums.txt"));
    const result = run(data.artifacts, [
      "--key-file",
      otherFile,
      "--public-key",
      data.publicFile,
    ]);
    assert.notEqual(result.status, 0);
    assert.match(result.stderr, /does not match/);
    assert.equal(result.stderr.includes("BEGIN PRIVATE KEY"), false);
    assert.deepEqual(readFileSync(path.join(data.artifacts, "checksums.txt")), before);
  } finally {
    rmSync(data.root, { recursive: true, force: true });
  }
});

test("fails on missing key, missing artifacts, and nested directories", () => {
  const data = fixture();
  try {
    const missingKey = run(
      data.artifacts,
      ["--public-key", data.publicFile],
      { WHATS_RS_UPDATE_SIGNING_KEY: "" },
    );
    assert.notEqual(missingKey.status, 0);
    assert.match(missingKey.stderr, /missing private key/);

    mkdirSync(path.join(data.artifacts, "nested"));
    const nested = run(data.artifacts, [
      "--key-file",
      data.privateFile,
      "--public-key",
      data.publicFile,
    ]);
    assert.notEqual(nested.status, 0);
    assert.match(nested.stderr, /non-file entry/);

    const missingDir = run(path.join(data.root, "absent"), [
      "--key-file",
      data.privateFile,
      "--public-key",
      data.publicFile,
    ]);
    assert.notEqual(missingDir.status, 0);
    assert.match(missingDir.stderr, /artifact directory is missing/);
  } finally {
    rmSync(data.root, { recursive: true, force: true });
  }
});
