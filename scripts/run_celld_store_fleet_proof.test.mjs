import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { connect, createServer } from 'node:net'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { fileURLToPath } from 'node:url'
import test from 'node:test'
import { EdgeZeroStore } from '../services/celld-store/src/index.js'
import { parseArgs } from './celld_store_tls_terminator.mjs'
import {
  faultProxy,
  runFleetProof,
  serviceConfig,
} from './run_celld_store_fleet_proof.mjs'

test('the deployed configuration carries a policy the service accepts', () => {
  const config = serviceConfig()
  assert.equal(config.name, 'edgezero-store')
  assert.equal(config.no_bundle, true)
  assert.deepEqual(config.migrations, [
    { tag: 'v1', new_sqlite_classes: ['EdgeZeroStore'] },
  ])
  assert.equal(
    EdgeZeroStore.internals.parsePolicy(config.vars.EDGEZERO_STORE_POLICY).mode,
    'trusted-network'
  )
})

test('a missing official binary fails before any command', async () => {
  await assert.rejects(
    runFleetProof({ env: {}, log: () => {} }),
    /CELLD_BIN must select/
  )
})

async function until(check) {
  const deadline = Date.now() + 5_000
  while (!check()) {
    assert.ok(Date.now() < deadline, 'fixture readiness deadline expired')
    await delay(10)
  }
}

async function within(promise, timeout = 8_000) {
  let timer
  try {
    return await Promise.race([
      promise,
      new Promise((_, reject) => {
        timer = setTimeout(
          () => reject(new Error('fixture completion deadline expired')),
          timeout
        )
      }),
    ])
  } finally {
    clearTimeout(timer)
  }
}

function alive(pid) {
  try {
    process.kill(pid, 0)
    return true
  } catch (error) {
    if (error.code === 'ESRCH') return false
    throw error
  }
}

for (const [phase, signal] of [
  ['deploy', 'SIGINT'],
  ['active', 'SIGTERM'],
  ['cleanup', 'SIGTERM'],
  ['failure', null],
]) {
  test(
    `fleet proof cleans owned resources after ${phase} ${signal ?? 'error'}`,
    { timeout: 15_000 },
    async () => {
      const fixture = mkdtempSync(join(tmpdir(), 'edgezero-fleet-signal-test-'))
      const bin = join(fixture, 'bin')
      const runtime = join(fixture, 'runtime')
      mkdirSync(bin)
      mkdirSync(runtime)
      const events = join(fixture, 'events.jsonl')
      writeFileSync(events, '')
      const executable = (name, source) => {
        const path = join(bin, name)
        writeFileSync(path, `#!${process.execPath}\n${source}`, { mode: 0o700 })
        return path
      }
      const celld = executable(
        'celld',
        `
      const fs = require("node:fs"), http = require("node:http"), cp = require("node:child_process");
      const args = process.argv.slice(2), phase = ${JSON.stringify(phase)};
      const event = (value) => fs.appendFileSync(${JSON.stringify(events)}, JSON.stringify(value) + "\\n");
      if (args[0] === "--version") console.log("celld 0.6.3");
      else if (args[0] === "--help" || args[0] === "diagnose") console.log("fixture");
      else if (args[0] === "deploy") {
        if (phase === "failure") process.exit(7);
        if (phase === "deploy") {
          const child = cp.spawn(process.execPath, ["-e", "process.on('SIGTERM', () => {}); setInterval(() => {}, 1000)"], {stdio:"inherit"});
          event({pid:process.pid, descendant:child.pid, ready:true});
          setInterval(() => {}, 1000);
        }
      } else {
        const listen = args[args.indexOf("--listen") + 1].split(":");
        event({pid:process.pid, proxy:args[args.indexOf("--advertise") + 1]});
        http.createServer((request, reply) => {
          if (request.url.includes("health")) reply.end("ok");
          else event({ready:true});
        }).listen(Number(listen[1]), listen[0]);
      }
    `
      )
      executable(
        'docker',
        `
      require("node:fs").appendFileSync(${JSON.stringify(events)}, JSON.stringify({docker:process.argv.slice(2)}) + "\\n");
      if (process.argv[2] === "rm" && ${JSON.stringify(phase)} === "cleanup") {
        process.on("SIGTERM", () => {});
        setInterval(() => {}, 1000);
      }
      if (process.argv[2] === "rm" && ${JSON.stringify(phase)} === "failure") process.exit(5);
    `
      )
      executable('curl', '')
      const rows = () =>
        readFileSync(events, 'utf8')
          .trim()
          .split('\n')
          .filter(Boolean)
          .map(JSON.parse)
      const child = spawn(
        process.execPath,
        [
          fileURLToPath(
            new URL('./run_celld_store_fleet_proof.mjs', import.meta.url)
          ),
        ],
        {
          detached: true,
          env: {
            ...process.env,
            PATH: `${bin}:${process.env.PATH}`,
            TMPDIR: runtime,
            CELLD_BIN: celld,
          },
          stdio: ['ignore', 'pipe', 'pipe'],
        }
      )
      let diagnostics = ''
      child.stdout.on('data', (chunk) => {
        diagnostics += chunk
      })
      child.stderr.on('data', (chunk) => {
        diagnostics += chunk
      })
      const closed = once(child, 'close')
      try {
        if (signal) {
          await until(() => rows().some((row) => row.ready))
          child.kill(signal) // Only the runner PID; detached children must be its responsibility.
          if (phase === 'cleanup') {
            await until(() => rows().some((row) => row.docker?.[0] === 'rm'))
            child.kill('SIGINT') // A second interruption must not bypass ongoing cleanup.
          }
        }
        const [code] = await within(closed)
        assert.equal(code, 1, diagnostics)
        const owned = rows()
          .flatMap((row) => [row.pid, row.descendant])
          .filter(Boolean)
        await until(() => owned.every((pid) => !alive(pid)))
        assert.equal(rows().filter((row) => row.docker?.[0] === 'rm').length, 1)
        assert.deepEqual(
          readdirSync(runtime),
          [],
          'temporary runtime tree was removed'
        )
        if (phase === 'active' || phase === 'cleanup') {
          const address = rows()
            .filter((row) => row.proxy)
            .at(-1).proxy
          await assert.rejects(
            new Promise((resolve, reject) => {
              const socket = connect(
                Number(address.split(':')[1]),
                '127.0.0.1',
                () => {
                  socket.destroy()
                  resolve()
                }
              )
              socket.once('error', reject)
            }),
            /ECONNREFUSED/
          )
        }
      } finally {
        try {
          process.kill(-child.pid, 'SIGKILL')
        } catch {
          /* already reaped */
        }
        for (const row of rows()) {
          for (const pid of [row.pid, row.descendant].filter(Boolean)) {
            try {
              process.kill(pid, 'SIGKILL')
            } catch {
              /* already reaped */
            }
          }
        }
        await within(closed, 2_000)
        rmSync(fixture, { recursive: true, force: true })
      }
    }
  )
}

function listen(server) {
  return new Promise((resolve) =>
    server.listen(0, '127.0.0.1', () => resolve(server.address().port))
  )
}

function exchange(port, payload) {
  return new Promise((resolve) => {
    const socket = connect(port, '127.0.0.1', () => socket.write(payload))
    let received = ''
    socket.on('data', (chunk) => {
      received += chunk
    })
    socket.on('close', () => resolve(received))
    socket.setTimeout(2_000, () => socket.destroy())
  })
}

test('closing the fault proxy releases live client and upstream sockets', async () => {
  let upstream
  const target = createServer((socket) => {
    upstream = socket
  })
  const targetPort = await listen(target)
  const probe = createServer()
  const proxyPort = await listen(probe)
  await new Promise((resolve) => probe.close(resolve))
  const proxy = faultProxy(proxyPort, targetPort)
  let client
  try {
    await once(proxy.server, 'listening')
    client = connect(proxyPort, '127.0.0.1')
    await once(client, 'connect')
    await until(() => upstream !== undefined)
    const closed = Promise.all([once(client, 'close'), once(upstream, 'close')])
    await within(proxy.close(), 1_000)
    await within(closed, 1_000)
  } finally {
    client?.destroy()
    upstream?.destroy()
    proxy.server.close()
    await new Promise((resolve) => target.close(resolve))
  }
})

test('the fault proxy forwards a marked request once, drops its reply, then passes traffic', async () => {
  const seen = []
  const target = createServer((socket) =>
    socket.on('data', (chunk) => {
      seen.push(chunk.toString())
      socket.end(`reply:${chunk}`)
    })
  )
  const targetPort = await listen(target)
  const probe = createServer()
  const proxyPort = await listen(probe)
  await new Promise((resolve) => probe.close(resolve))
  const proxy = faultProxy(proxyPort, targetPort)
  try {
    await new Promise((resolve) => proxy.server.once('listening', resolve))
    proxy.forwarded.set('marker', 0)
    proxy.dropNext = 'marker'
    assert.equal(await exchange(proxyPort, 'request-with-marker'), '')
    assert.deepEqual(
      seen,
      ['request-with-marker'],
      'the target ran the request'
    )
    assert.equal(proxy.forwarded.get('marker'), 1)
    assert.ok(
      proxy.droppedAfterReply.has('marker'),
      "the drop followed the target's answer"
    )
    assert.equal(await exchange(proxyPort, 'plain'), 'reply:plain')
  } finally {
    proxy.server.close()
    target.close()
  }
})

test('the fault proxy can hold delivery before the target runs it', async () => {
  const target = createServer((socket) =>
    socket.on('data', (chunk) => socket.end(`reply:${chunk}`))
  )
  const targetPort = await listen(target)
  const probe = createServer()
  const proxyPort = await listen(probe)
  await new Promise((resolve) => probe.close(resolve))
  const proxy = faultProxy(proxyPort, targetPort)
  try {
    await new Promise((resolve) => proxy.server.once('listening', resolve))
    const until = Date.now() + 100
    proxy.holdUntil.set('held-marker', until)
    assert.equal(await exchange(proxyPort, 'held-marker'), 'reply:held-marker')
    assert.ok(
      Date.now() >= until,
      'delivery was not released before the selected deadline'
    )
  } finally {
    proxy.server.close()
    target.close()
  }
})

test("the fault proxy waits for a slow target's answer before dropping it", async () => {
  let answeredAt
  const target = createServer((socket) =>
    socket.on('data', async (chunk) => {
      await delay(500)
      answeredAt = Date.now()
      socket.end(`reply:${chunk}`)
    })
  )
  const targetPort = await listen(target)
  const probe = createServer()
  const proxyPort = await listen(probe)
  await new Promise((resolve) => probe.close(resolve))
  const proxy = faultProxy(proxyPort, targetPort)
  try {
    await new Promise((resolve) => proxy.server.once('listening', resolve))
    proxy.dropNext = 'marker'
    assert.equal(await exchange(proxyPort, 'slow-marker'), '')
    assert.ok(
      answeredAt !== undefined && Date.now() >= answeredAt,
      'the client lost its connection before the target answered'
    )
    assert.ok(proxy.droppedAfterReply.has('marker'))
  } finally {
    proxy.server.close()
    target.close()
  }
})

test('the fault proxy holds a selected delivery of a marked request until released', async () => {
  const seen = []
  const target = createServer((socket) =>
    socket.on('data', (chunk) => {
      seen.push(chunk.toString())
      socket.end(`reply:${chunk}`)
    })
  )
  const targetPort = await listen(target)
  const probe = createServer()
  const proxyPort = await listen(probe)
  await new Promise((resolve) => probe.close(resolve))
  const proxy = faultProxy(proxyPort, targetPort)
  try {
    await new Promise((resolve) => proxy.server.once('listening', resolve))
    proxy.forwarded.set('marker', 0)
    proxy.dropNext = 'marker'
    proxy.holdDelivery.set('marker', 2)
    assert.equal(await exchange(proxyPort, 'first-marker'), '')
    assert.ok(proxy.droppedAfterReply.has('marker'))
    assert.equal(proxy.release, null)
    const resent = exchange(proxyPort, 'second-marker')
    await until(() => proxy.release !== null)
    await delay(100)
    assert.deepEqual(
      seen,
      ['first-marker'],
      'the held delivery has not reached the target'
    )
    proxy.release()
    assert.equal(await resent, 'reply:second-marker')
    assert.deepEqual(seen, ['first-marker', 'second-marker'])
    assert.equal(proxy.forwarded.get('marker'), 2)
    assert.equal(
      await exchange(proxyPort, 'third-marker'),
      'reply:third-marker',
      'only the selected delivery is held'
    )
  } finally {
    proxy.server.close()
    target.close()
  }
})

test('the TLS terminator requires explicit certificate, key and target', () => {
  assert.throws(() => parseArgs([]), /required/)
  assert.throws(() => parseArgs(['--cert', 'c']), /required/)
  assert.throws(() => parseArgs(['--bogus', 'x']), /usage/)
  assert.deepEqual(
    parseArgs(['--cert', 'c', '--key', 'k', '--target', '127.0.0.1:1']),
    {
      listen: '127.0.0.1:0',
      cert: 'c',
      key: 'k',
      target: '127.0.0.1:1',
    }
  )
})
