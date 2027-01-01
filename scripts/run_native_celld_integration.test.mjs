import assert from 'node:assert/strict'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import test from 'node:test'
import {
  CELLD_VERSION,
  fixtureEnvironment,
  runCommand,
  runIntegration,
} from './run_native_celld_integration.mjs'

const binary = resolve('fixture-celld')

function fixture(extra = {}) {
  const calls = []
  const options = {
    env: {
      CELLD_BIN: binary,
      PATH: '/fixture/path',
      HOME: '/fixture/home',
      AWS_SECRET_ACCESS_KEY: 'must-not-propagate',
      HTTP_PROXY: 'must-not-propagate',
      SSL_CERT_FILE: 'must-not-propagate',
    },
    executable: async () => {},
    digest: async () => 'f'.repeat(64),
    command: async (command, args, options) => {
      calls.push({ command, args, options })
      if (args[0] === '--version')
        return { stdout: `${CELLD_VERSION}\n`, stderr: '' }
      return {
        stdout: 'celld — self-hosted, distributed Durable Objects\n',
        stderr: '',
      }
    },
    log: () => {},
    ...extra,
  }
  return { calls, options }
}

test('fixture environment excludes deployment credentials, proxies and inherited trust inputs', () => {
  assert.deepEqual(
    fixtureEnvironment(
      {
        PATH: 'path',
        HOME: 'home',
        CARGO_HOME: 'cargo',
        RUSTUP_TOOLCHAIN: '1.95.0',
        CELLD_BIN: 'ignored',
        TMPDIR: '/fixture/tmp',
        RUST_TEST_THREADS: '8',
        AWS_ACCESS_KEY_ID: 'secret',
        CELLD_APP_TOKEN: 'secret',
        ALL_PROXY: 'proxy',
        SSL_CERT_FILE: 'ca',
      },
      binary,
      '/fixture/service'
    ),
    {
      PATH: 'path',
      HOME: 'home',
      CARGO_HOME: 'cargo',
      RUSTUP_TOOLCHAIN: '1.95.0',
      CELLD_BIN: binary,
      EDGEZERO_CELLD_STORE_SERVICE: '/fixture/service',
      TMPDIR: '/fixture/tmp',
      RUST_TEST_THREADS: '1',
    }
  )
})

test('missing binary is a failed prerequisite, never a passing skip', async () => {
  const { calls, options } = fixture({ env: {} })
  await assert.rejects(runIntegration(options), /CELLD_BIN must explicitly/)
  assert.equal(calls.length, 0)
})

test('unavailable executable stops before any command', async () => {
  const { calls, options } = fixture({
    executable: async () => {
      throw new Error('not executable')
    },
  })
  await assert.rejects(runIntegration(options), /not executable/)
  assert.equal(calls.length, 0)
})

test('a different celld release is not the pinned proof', async () => {
  const { calls, options } = fixture({
    command: async (command, args) => {
      calls.push({ command, args })
      return { stdout: 'celld 0.6.2\n', stderr: '' }
    },
  })
  await assert.rejects(runIntegration(options), /not the pinned/)
  assert.equal(calls.length, 1)
})

test('a modified celld cannot masquerade as the official release', async () => {
  const { options } = fixture({
    command: async (command, args) => ({
      stdout:
        args[0] === '--version' ? CELLD_VERSION : '--store-api-config PATH',
      stderr: '',
    }),
  })
  await assert.rejects(runIntegration(options), /modified build/)
})

test('version and release checks precede the exact nonzero generated proof', async () => {
  const { calls, options } = fixture()
  await runIntegration(options)
  assert.equal(calls.length, 4)
  assert.deepEqual(calls[0].args, ['--version'])
  assert.deepEqual(calls[1].args, ['--help'])
  assert.equal(calls[2].command, 'scripts/run_test_nonzero.sh')
  assert.equal(calls[2].args[0], '--ignored')
  const sentinel = 'generated_native_consumer_uses_stock_celld_store_service'
  assert.equal(
    calls[2].args[1],
    `${sentinel}\ngenerated_native_consumer_uses_stock_celld_store_records`
  )
  assert.equal(
    calls[2].args.at(-1),
    'generated_native_consumer_uses_stock_celld_store_',
    'filter includes ordinary and record consumers, not deterministic suite'
  )
  assert.equal(
    calls[3].args[1],
    'stock_celld_public_contract_races_and_lost_acknowledgement'
  )
  assert.ok(calls[3].args.includes('records'))
  assert.ok(calls[3].args.includes('stock_records_interop'))
  assert.ok(!calls[3].args.includes('records-v2'))
  assert.ok(calls[2].args.includes('--offline'))
  assert.match(
    calls[2].options.env.EDGEZERO_CELLD_STORE_SERVICE,
    /services\/celld-store$/
  )
  for (const call of calls) {
    assert.equal(call.options.env.AWS_SECRET_ACCESS_KEY, undefined)
    assert.equal(call.options.env.HTTP_PROXY, undefined)
    assert.equal(call.options.env.SSL_CERT_FILE, undefined)
    assert.equal(
      call.options.env.RUST_TEST_THREADS,
      '1',
      'generated builds and fixture state are serialized'
    )
  }
})

test('changing the tested executable invalidates acceptance', async () => {
  let count = 0
  const { options } = fixture({
    digest: async () => (++count === 1 ? 'a' : 'b').repeat(64),
  })
  await assert.rejects(runIntegration(options), /executable changed/)
})

test('command failure is observable', async () => {
  await assert.rejects(
    runCommand(process.execPath, ['-e', 'process.exit(7)'], {
      cwd: process.cwd(),
      env: {},
      timeoutMs: 5_000,
    }),
    /code=7/
  )
})

test(
  'command timeout terminates and reaps its owned descendant',
  { skip: process.platform === 'win32' },
  async () => {
    const root = await mkdtemp(join(tmpdir(), 'celld-runner-test-'))
    const pidFile = join(root, 'child.pid')
    const exitFile = join(root, 'exit.json')
    let reaped = false
    try {
      const source = `
      const { spawn } = require('node:child_process');
      const { writeFileSync } = require('node:fs');
      // Stay alive to reap the child. Never forward a signal to it.
      process.on('SIGTERM', () => {});
      // Exit on our own if a broken runner only signals the parent.
      const child = spawn(process.execPath, ['-e', 'setTimeout(() => {}, 2000)'], { stdio: 'ignore' });
      writeFileSync(process.argv[1], String(child.pid));
      child.on('exit', (code, signal) => {
        process.on('exit', (parentCode) => {
          writeFileSync(process.argv[2], JSON.stringify({ code, signal, parentCode }));
        });
      });
    `
      await assert.rejects(
        runCommand(process.execPath, ['-e', source, pidFile, exitFile], {
          cwd: root,
          env: {},
          timeoutMs: 1_000,
        }),
        /deadline exceeded/
      )
      assert.deepEqual(JSON.parse(await readFile(exitFile, 'utf8')), {
        code: null,
        signal: 'SIGTERM',
        parentCode: 0,
      })
      const pid = Number(await readFile(pidFile, 'utf8'))
      assert.throws(() => process.kill(pid, 0), { code: 'ESRCH' })
      reaped = true
    } finally {
      try {
        if (!reaped) {
          const pid = Number(await readFile(pidFile, 'utf8'))
          if (pid > 0) process.kill(pid, 'SIGKILL')
        }
      } catch (error) {
        // A cleanup failure other than an already-gone process is the real error.
        // eslint-disable-next-line no-unsafe-finally
        if (error.code !== 'ENOENT' && error.code !== 'ESRCH') throw error
      } finally {
        await rm(root, { recursive: true, force: true })
      }
    }
  }
)
