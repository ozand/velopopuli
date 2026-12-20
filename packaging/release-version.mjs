import { readFileSync, writeFileSync } from 'node:fs'

const version = process.argv[2]
const mode = process.argv[3]
if (!/^(0|[1-9]\d*)(\.(0|[1-9]\d*)){2}$/.test(version ?? '') || !['--check', '--write'].includes(mode)) {
  throw new Error('Usage: node packaging/release-version.mjs X.Y.Z --check|--write')
}

const files = [
  ...['src-tauri', 'crates/core', 'crates/relay'].map((dir) => [`${dir}/Cargo.toml`, /^version = "([^"]+)"/m, 1]),
  ['Cargo.lock', /(?<=^name = "velopopuli(?:-core|-relay)?"\r?\n)version = "([^"]+)"/gm, 3],
  ['packaging/arch/PKGBUILD', /^pkgver=(\S+)/m, 1]
]

const changes = []
for (const file of ['package.json', 'package-lock.json', 'src-tauri/tauri.conf.json']) {
  const contents = readFileSync(file, 'utf8')
  const json = JSON.parse(contents)
  const packages = file === 'package-lock.json' ? [json, json.packages['']] : [json]
  if (packages.some((pkg) => pkg.version !== version)) {
    for (const pkg of packages) pkg.version = version
    changes.push({ file, updated: JSON.stringify(json, null, 2) + '\n' })
  }
}
for (const [file, pattern, expected] of files) {
  const contents = readFileSync(file, 'utf8')
  let matches = 0
  const updated = contents.replace(pattern, (line, previous) => {
    matches += 1
    return line.replace(previous, version)
  })
  if (matches !== expected) throw new Error(`Unexpected version fields in ${file}`)
  if (updated !== contents) changes.push({ file, updated })
}

if (mode === '--check' && changes.length) {
  throw new Error(`Version ${version} does not match ${changes.map(({ file }) => file).join(', ')}`)
}
for (const { file, updated } of changes) writeFileSync(file, updated)
