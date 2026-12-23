#!/usr/bin/env node
// Sync the workspace version from Cargo.toml to all npm/*/package.json manifests
// (including optionalDependencies of root packages) and the MCP Registry server.json
// (`version` and the OCI `packages[].identifier` tag), plus the Dockerfile `ARG GDOCS_VERSION`.
//
// Usage:
//   node scripts/sync-version.mjs           # update files in place
//   node scripts/sync-version.mjs --check   # exit 1 if anything is out of date

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const CHECK = process.argv.includes('--check');

function readCargoVersion() {
  const cargoToml = path.join(ROOT, 'Cargo.toml');
  const text = fs.readFileSync(cargoToml, 'utf8');

  const section =
    text.match(/^\[workspace\.package\]([\s\S]*?)(?=^\[|$(?![\s\S]))/m) ||
    text.match(/^\[package\]([\s\S]*?)(?=^\[|$(?![\s\S]))/m);
  if (!section) {
    throw new Error(`could not find [workspace.package] or [package] in ${cargoToml}`);
  }

  const version = section[1].match(/^\s*version\s*=\s*"([^"]+)"\s*$/m);
  if (!version) {
    throw new Error(`could not find version in ${cargoToml}`);
  }

  return version[1];
}

function readJson(file) {
  return JSON.parse(fs.readFileSync(file, 'utf8'));
}

function writeJson(file, data) {
  const next = `${JSON.stringify(data, null, 2)}\n`;
  const current = fs.readFileSync(file, 'utf8').replace(/\r\n/g, '\n');
  if (current === next) return false;
  fs.writeFileSync(file, next);
  return true;
}

function collectManifests() {
  const files = [];
  for (const name of ['package.json', 'server.json']) {
    const file = path.join(ROOT, name);
    if (fs.existsSync(file)) files.push(file);
  }

  const npmDir = path.join(ROOT, 'npm');
  if (fs.existsSync(npmDir)) {
    const entries = fs
      .readdirSync(npmDir, { withFileTypes: true })
      .filter((entry) => entry.isDirectory())
      .sort((a, b) => a.name.localeCompare(b.name));
    for (const entry of entries) {
      const manifest = path.join(npmDir, entry.name, 'package.json');
      if (fs.existsSync(manifest)) files.push(manifest);
    }
  }
  return files;
}

function main() {
  const version = readCargoVersion();

  if (!/^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/.test(version)) {
    throw new Error(`Cargo.toml version "${version}" is not a valid semver version`);
  }

  const files = collectManifests();
  if (files.length === 0) {
    throw new Error('no package.json manifests found under repo root or npm/*');
  }

  const manifestNames = new Set();
  const manifests = files.map((file) => {
    const data = readJson(file);
    if (data.name) manifestNames.add(data.name);
    return { file, data };
  });

  // Ensure every optional platform package referenced by a root package has a manifest under npm/.
  for (const { file, data } of manifests) {
    if (!data.optionalDependencies) continue;
    for (const depName of Object.keys(data.optionalDependencies)) {
      if (!manifestNames.has(depName)) {
        throw new Error(
          `${path.relative(ROOT, file)} lists optionalDependency "${depName}" but no matching npm/*/package.json was found`,
        );
      }
    }
  }

  let changed = 0;
  let stale = 0;

  for (const { file, data } of manifests) {
    const previous = data.version;

    data.version = version;

    if (data.optionalDependencies) {
      for (const name of Object.keys(data.optionalDependencies)) {
        data.optionalDependencies[name] = version;
      }
    }

    for (const pkg of data.packages ?? []) {
      if (pkg.registryType === 'oci') {
        pkg.identifier = pkg.identifier.replace(/:[^:/]+$/, `:${version}`);
      }
    }

    if (previous !== version) stale += 1;

    if (CHECK) {
      const serialized = `${JSON.stringify(data, null, 2)}\n`;
      const current = fs.readFileSync(file, 'utf8').replace(/\r\n/g, '\n');
      if (current !== serialized) {
        console.error(`[sync-version] out of date: ${path.relative(ROOT, file)}`);
        changed += 1;
      }
      continue;
    }

    if (writeJson(file, data)) {
      console.log(
        `[sync-version] ${path.relative(ROOT, file)}: ${previous ?? '(none)'} -> ${version}`,
      );
      changed += 1;
    }
  }

  const dockerfile = path.join(ROOT, 'Dockerfile');
  const dockerText = fs.readFileSync(dockerfile, 'utf8');
  const arg = dockerText.match(/^ARG GDOCS_VERSION=.*$/m)?.[0];
  if (!arg) {
    throw new Error('Dockerfile has no "ARG GDOCS_VERSION=" line');
  }
  const nextArg = `ARG GDOCS_VERSION=${version}`;
  if (arg !== nextArg) {
    if (CHECK) {
      console.error('[sync-version] out of date: Dockerfile');
    } else {
      fs.writeFileSync(dockerfile, dockerText.replace(arg, nextArg));
      console.log(`[sync-version] Dockerfile: ${arg} -> ${nextArg}`);
    }
    changed += 1;
  }

  if (CHECK) {
    if (changed > 0) {
      console.error(
        `[sync-version] ${changed} file(s) need updating; run node scripts/sync-version.mjs`,
      );
      process.exitCode = 1;
    } else {
      console.log(`[sync-version] all ${files.length} package versions are ${version}`);
    }
    return;
  }

  if (changed === 0) {
    console.log(`[sync-version] all ${files.length} package versions already ${version}`);
  } else {
    console.log(
      `[sync-version] updated ${changed} file(s) to ${version} (${stale} version changes)`,
    );
  }
}

try {
  main();
} catch (error) {
  console.error(`[sync-version] ${error.message}`);
  process.exit(1);
}
