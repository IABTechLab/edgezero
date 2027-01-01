#!/usr/bin/env node
// The generated TLS proof requires Linux, where SSL_CERT_FILE supplies the fixture CA.
import { spawn } from 'node:child_process'
import { constants, createReadStream } from 'node:fs'
import { access } from 'node:fs/promises'
import { createHash } from 'node:crypto'
import { isAbsolute, resolve } from 'node:path'
import { fileURLToPath, pathToFileURL } from 'node:url'

const root = fileURLToPath(new URL('../', import.meta.url))
const sentinel = 'generated_native_consumer_uses_stock_celld_store_service'
const recordSentinel =
  'generated_native_consumer_uses_stock_celld_store_records'
// The official release this proof is pinned to.
export const CELLD_VERSION = 'celld 0.6.3'
const inherited = [
  'PATH',
  'HOME',
  'CARGO_HOME',
  'RUSTUP_HOME',
  'RUSTUP_TOOLCHAIN',
  'RUSTC',
  'RUSTDOC',
  'RUSTFLAGS',
  'CARGO_BUILD_JOBS',
  'CARGO_TARGET_DIR',
  'EDGEZERO_GENERATED_TEST_TARGET_DIR',
  'TMPDIR',
]

export function fixtureEnvironment(
  source,
  binary,
  service = resolve(root, 'services/celld-store')
) {
  const env = {}
  for (const name of inherited) {
    if (source[name] !== undefined) env[name] = source[name]
  }
  env.RUST_TEST_THREADS = '1'
  env.CELLD_BIN = binary
  env.EDGEZERO_CELLD_STORE_SERVICE = service
  return env
}

async function binaryDigest(path) {
  const hash = createHash('sha256')
  for await (const chunk of createReadStream(path)) hash.update(chunk)
  return hash.digest('hex')
}

// One process group per owned command. A failed or interrupted proof must not
// leave a generated app or celld descendant running.
export function runCommand(command, args, { cwd, env, timeoutMs = 600_000 }) {
  return new Promise((resolveCommand, reject) => {
    const child = spawn(command, args, {
      cwd,
      env,
      detached: process.platform !== 'win32',
      stdio: ['ignore', 'pipe', 'pipe'],
    })
    let stdout = ''
    let stderr = ''
    let failure
    let force
    const kill = (signal) => {
      try {
        if (process.platform === 'win32') child.kill(signal)
        else process.kill(-child.pid, signal)
      } catch (error) {
        if (error.code !== 'ESRCH') failure ??= error
      }
    }
    const stop = (reason) => {
      failure ??= new Error(reason)
      if (force) return
      kill('SIGTERM')
      force = setTimeout(() => kill('SIGKILL'), 2_000)
      force.unref()
    }
    const onInterrupt = () => stop('native celld proof interrupted')
    process.on('SIGINT', onInterrupt)
    process.on('SIGTERM', onInterrupt)
    const timer = setTimeout(
      () => stop('native celld proof deadline exceeded'),
      timeoutMs
    )
    child.stdout.on('data', (chunk) => {
      process.stdout.write(chunk)
      stdout = (stdout + chunk.toString()).slice(-65_536)
    })
    child.stderr.on('data', (chunk) => {
      process.stderr.write(chunk)
      stderr = (stderr + chunk.toString()).slice(-65_536)
    })
    const clean = () => {
      clearTimeout(timer)
      if (force) clearTimeout(force)
      process.removeListener('SIGINT', onInterrupt)
      process.removeListener('SIGTERM', onInterrupt)
    }
    child.once('error', (error) => {
      clean()
      reject(error)
    })
    child.once('close', (code, signal) => {
      clean()
      // Stop any process that outlived the failed command.
      if (failure || code !== 0) kill('SIGKILL')
      if (failure) reject(failure)
      else if (code !== 0)
        reject(
          new Error(
            `${command} failed: code=${code} signal=${signal}\n${stderr}`
          )
        )
      else resolveCommand({ stdout, stderr })
    })
  })
}

export async function runIntegration({
  env = process.env,
  cwd = root,
  command = runCommand,
  executable = (path) => access(path, constants.X_OK),
  digest = binaryDigest,
  log = console.log,
} = {}) {
  const selected = env.CELLD_BIN
  if (!selected || !isAbsolute(selected)) {
    throw new Error(
      'CELLD_BIN must explicitly select an absolute official celld executable; no passing skip'
    )
  }
  const binary = resolve(selected)
  await executable(binary)
  const childEnv = fixtureEnvironment(
    env,
    binary,
    resolve(cwd, 'services/celld-store')
  )
  const version = await command(binary, ['--version'], {
    cwd,
    env: childEnv,
    timeoutMs: 10_000,
  })
  if (version.stdout.trim() !== CELLD_VERSION) {
    throw new Error(
      `selected celld reports "${version.stdout.trim()}", not the pinned "${CELLD_VERSION}"`
    )
  }
  const help = await command(binary, ['--help'], {
    cwd,
    env: childEnv,
    timeoutMs: 10_000,
  })
  if (help.stdout.includes('--store-api-config'))
    throw new Error(
      'selected celld is a modified build; this proof requires the official release'
    )
  const fingerprint = await digest(binary)
  if (!/^[a-f0-9]{64}$/.test(fingerprint))
    throw new Error('invalid celld executable fingerprint')
  log(`celld executable SHA-256 ${fingerprint}`)
  await command(
    'scripts/run_test_nonzero.sh',
    [
      '--ignored',
      [sentinel, recordSentinel].join('\n'),
      'cargo',
      'test',
      '--offline',
      '--locked',
      '-p',
      'edgezero-cli',
      '--no-default-features',
      '--features',
      'cli,edgezero-adapter-axum',
      '--test',
      'celld_generated_proof',
      'generated_native_consumer_uses_stock_celld_store_',
    ],
    { cwd, env: childEnv, timeoutMs: 600_000 }
  )
  await command(
    'scripts/run_test_nonzero.sh',
    [
      '--ignored',
      'stock_celld_public_contract_races_and_lost_acknowledgement',
      'cargo',
      'test',
      '--offline',
      '--locked',
      '-p',
      'edgezero-store-celld',
      '--no-default-features',
      '--features',
      'records',
      '--test',
      'stock_records_interop',
    ],
    { cwd, env: childEnv, timeoutMs: 600_000 }
  )
  if ((await digest(binary)) !== fingerprint)
    throw new Error('celld executable changed during proof')
  log(
    'Generated consumer passed against official celld and the EdgeZero store service. Fleet proof is scripts/run_celld_store_fleet_proof.mjs.'
  )
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(process.argv[1]).href
) {
  runIntegration().catch((error) => {
    console.error(error.message)
    process.exitCode = 1
  })
}
