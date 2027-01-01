import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import test from 'node:test'
import { parse } from 'yaml'

const root = fileURLToPath(new URL('../', import.meta.url))
const helper = join(root, 'scripts/ci_viceroy.sh')
const digest = (value) => createHash('sha256').update(value).digest('hex')

function command(program, args, options = {}) {
  const result = spawnSync(program, args, { encoding: 'utf8', ...options })
  assert.equal(result.status, 0, result.stderr || result.error?.message)
  return result.stdout.trim()
}

function workflow(path) {
  const value = parse(readFileSync(path, 'utf8'), {
    version: '1.2',
    uniqueKeys: true,
  })
  assert.ok(
    value && typeof value === 'object' && !Array.isArray(value),
    'workflow must be a mapping'
  )
  assert.ok(
    value.jobs && typeof value.jobs === 'object' && !Array.isArray(value.jobs),
    'workflow jobs must be a mapping'
  )
  return value
}

const tests = workflow(join(root, '.github/workflows/test.yml'))
const format = workflow(join(root, '.github/workflows/format.yml'))
const host = tests.jobs['host-tests']
const adapters = tests.jobs['adapter-wasm-tests']

const yamlContractName = 'workflow YAML preserves trigger keys and scalar types'

test('CLI-only compilation is isolated from adapter feature unification', () => {
  const check =
    'cargo check --offline --locked -p edgezero-cli --lib --no-default-features --features cli'
  assert.ok(format.jobs.format.steps.some((step) => step.run?.includes(check)))
  assert.ok(
    readFileSync(join(root, 'scripts/run_tests.sh'), 'utf8').includes(check)
  )
})

test('native store dependency contract fails closed on an AWS-only graph error', (t) => {
  const directory = mkdtempSync(join(tmpdir(), 'edgezero-native-store-graph-'))
  t.after(() => rmSync(directory, { recursive: true, force: true }))
  writeFileSync(
    join(directory, 'cargo'),
    `#!/bin/sh
case " $* " in
  *' --format '*' --features aws-stores,aws-dynamodb '*)
    if [ "\${FAIL_AWS_GRAPH:-}" = 1 ]; then
      echo 'injected AWS-only graph failure' >&2
      exit 42
    fi ;;
  *' --format '*' -p edgezero-store-aws '*) ;;
  *' -p edgezero-store-aws '*' --features dynamodb-kv '*) echo 'aws-sdk-dynamodb v1.0.0' ;;
  *' -p edgezero-store-aws '*' --features dynamodb-records '*) echo 'aws-sdk-dynamodb v1.0.0' ;;
  *' -p edgezero-store-aws '*' --features secrets-manager '*) echo 'aws-sdk-secretsmanager v1.0.0' ;;
  *' --format '*' -p edgezero-store-celld '*' --features kv '*) echo 'edgezero-store-celld v0.1.0|kv' ;;
  *' --format '*' -p edgezero-store-celld '*' --features records '*) echo 'edgezero-store-celld v0.1.0|records' ;;
  *' --format '*' --features aws-dynamodb '*) echo 'edgezero-store-aws v0.1.0|dynamodb-kv' ;;
  *' --format '*' --features aws-dynamodb-records '*) echo 'edgezero-store-aws v0.1.0|dynamodb-kv,dynamodb-records' ;;
  *' --format '*' --features celld-kv '*) echo 'edgezero-store-celld v0.1.0|kv' ;;
  *' --format '*' --features celld-records '*) echo 'edgezero-store-celld v0.1.0|kv,records' ;;
esac
`,
    { mode: 0o755 }
  )
  const args = [join(root, 'scripts/check_native_store_dependency_contract.sh')]
  const env = {
    ...process.env,
    PATH: `${directory}:${process.env.PATH}`,
    FAIL_AWS_GRAPH: '0',
  }
  const success = spawnSync('bash', args, {
    encoding: 'utf8',
    env,
    timeout: 10_000,
  })
  assert.equal(success.status, 0, success.stderr || success.error?.message)
  const failure = spawnSync('bash', args, {
    encoding: 'utf8',
    env: { ...env, FAIL_AWS_GRAPH: '1' },
    timeout: 10_000,
  })
  assert.match(failure.stderr, /injected AWS-only graph failure/)
  assert.equal(failure.status, 1)
  assert.doesNotMatch(failure.stdout, /isolation graphs passed/)
})

test('complete local suite requires the repaired Viceroy before any long step', (t) => {
  const directory = mkdtempSync(join(tmpdir(), 'edgezero-run-tests-'))
  t.after(() => rmSync(directory, { recursive: true, force: true }))
  const calls = join(directory, 'calls.jsonl')
  for (const executable of ['cargo', 'rustup', 'npm', 'node']) {
    writeFileSync(
      join(directory, executable),
      `#!${process.execPath}
const fs = require("node:fs");
const args = process.argv.slice(2);
fs.appendFileSync(process.env.TOOLING_CALLS, JSON.stringify([${JSON.stringify(executable)}, ...args]) + "\\n");
if (${JSON.stringify(executable)} === "rustup") {
  process.stdout.write("wasm32-unknown-unknown\\nwasm32-wasip1\\nwasm32-wasip2\\n");
}
process.exit(${JSON.stringify(executable)} === "npm" ? 41 : 0);
`,
      { mode: 0o755 }
    )
  }
  const viceroy = join(directory, 'viceroy-readiness')
  writeFileSync(viceroy, '#!/bin/sh\n', { mode: 0o755 })
  for (const selected of [undefined, join(directory, 'missing'), viceroy]) {
    writeFileSync(calls, '')
    const env = {
      ...process.env,
      PATH: `${directory}:/usr/bin:/bin`,
      TOOLING_CALLS: calls,
    }
    delete env.VICEROY_BIN
    if (selected) {
      env.VICEROY_BIN = selected
    }
    const result = spawnSync(
      '/bin/bash',
      [join(root, 'scripts/run_tests.sh')],
      {
        encoding: 'utf8',
        env,
        timeout: 10_000,
      }
    )
    const recorded = readFileSync(calls, 'utf8')
      .trim()
      .split('\n')
      .filter(Boolean)
      .map(JSON.parse)
    if (selected === viceroy) {
      assert.equal(result.status, 41, result.stderr || result.error?.message)
      assert.deepEqual(recorded.at(-1).slice(0, 2), ['npm', 'ci'])
    } else {
      assert.equal(result.status, 1, result.stderr || result.error?.message)
      assert.match(result.stderr, /VICEROY_BIN must name the repaired Viceroy/)
      assert.ok(
        recorded.every(([program]) => program === 'rustup'),
        JSON.stringify(recorded)
      )
    }
  }
})

test(yamlContractName, () => {
  assert.deepEqual(tests.on, {
    push: { branches: ['main'] },
    pull_request: null,
  })
  assert.equal(host.strategy['fail-fast'], false)
  const checkout = host.steps.find(
    (step) => step.uses === 'actions/checkout@v6'
  )
  assert.equal(checkout.with['persist-credentials'], false)
  const toolchain = host.steps.find((step) =>
    step.uses?.startsWith('actions-rust-lang/setup-rust-toolchain@')
  )
  assert.equal(toolchain.with.cache, 'false')
  const fetch = host.steps.find(
    (step) => step.name === 'Fetch dependencies (locked)'
  )
  assert.ok(fetch.run.startsWith('cargo fetch --locked\n'))
  assert.ok(
    fetch.run.includes('--manifest-path examples/app-demo/Cargo.toml\n')
  )
})

test('workflow parsing runs without external tools in PATH', (t) => {
  const directory = mkdtempSync(join(tmpdir(), 'edgezero-node-only-workflow-'))
  t.after(() => rmSync(directory, { recursive: true, force: true }))
  const env = { ...process.env, PATH: directory }
  delete env.NODE_TEST_CONTEXT
  const child = spawnSync(
    process.execPath,
    [
      '--test',
      '--test-reporter=tap',
      '--test-name-pattern',
      yamlContractName,
      fileURLToPath(import.meta.url),
    ],
    { cwd: root, encoding: 'utf8', env, timeout: 10_000 }
  )
  assert.equal(child.status, 0, child.stderr || child.error?.message)
  assert.match(child.stdout, /^# pass 1$/m)
})

test('workflow parsing rejects malformed YAML, duplicate keys and non-mappings', (t) => {
  const directory = mkdtempSync(join(tmpdir(), 'edgezero-workflow-parser-'))
  t.after(() => rmSync(directory, { recursive: true, force: true }))
  const path = join(directory, 'workflow.yml')
  writeFileSync(path, 'jobs: {}\n')
  assert.deepEqual(workflow(path), { jobs: {} })
  for (const source of [
    'jobs: [\n',
    'jobs:\n  duplicate: {}\n  duplicate: {}\n',
    'jobs: {}\njobs: {}\n',
    'jobs: []\n',
    'jobs: null\n',
    '[]\n',
    '',
  ]) {
    writeFileSync(path, source)
    assert.throws(() => workflow(path))
  }
})

const toolingInstall =
  'npm ci --prefix scripts --ignore-scripts --no-audit --no-fund'
const toolingTest = 'node --test scripts/ci_tooling.test.mjs'

test('acceptance guards reuse one native harness built before workspace and CLI consumers', () => {
  const buildAt = host.steps.findIndex(
    (step) => step.name === 'Build native test harness'
  )
  assert.ok(buildAt >= 0)
  const build = host.steps[buildAt]
  assert.equal(build.if, "matrix.suite == 'workspace' || matrix.suite == 'cli'")
  assert.match(
    build.run,
    /cargo build --offline --locked --manifest-path crates\/edgezero-test-harness\/Cargo\.toml --target-dir "\$target"/
  )
  assert.match(
    build.run,
    /EDGEZERO_TEST_HARNESS_BIN=\$target\/debug\/edgezero-test-harness/
  )
  for (const name of [
    'Outbound evidence tool contracts',
    'Shared outbound policy contracts',
    'Bundled demo logging and fallback TCP contracts',
  ]) {
    const at = host.steps.findIndex((step) => step.name === name)
    assert.ok(at >= 0, name)
    assert.ok(buildAt < at, name)
  }
  const evidence = host.steps.find(
    (step) => step.name === 'Outbound evidence tool contracts'
  )
  assert.match(
    evidence.run,
    /"\$EDGEZERO_TEST_HARNESS_BIN" acceptance --manifest/
  )
  assert.match(
    evidence.run,
    /"\$EDGEZERO_TEST_HARNESS_BIN" acceptance --coverage/
  )
  assert.doesNotMatch(evidence.run, /\bnode\b|cargo run/)
})

test('tooling dependencies are locked and installed before CI and local guards', () => {
  const owners = Object.values(tests.jobs).flatMap((job) =>
    job.steps.filter((step) => step.run?.includes(toolingInstall))
  )
  assert.equal(owners.length, 1)
  assert.equal(owners[0].if, "matrix.suite == 'workspace'")
  assert.equal(owners[0]['continue-on-error'], undefined)
  assert.ok(
    owners[0].run.indexOf(toolingInstall) < owners[0].run.indexOf(toolingTest)
  )
  const local = readFileSync(join(root, 'scripts/run_tests.sh'), 'utf8')
  assert.ok(local.includes(toolingInstall))
  assert.ok(local.indexOf(toolingInstall) < local.indexOf(toolingTest))
  const manifest = JSON.parse(
    readFileSync(join(root, 'scripts/package.json'), 'utf8')
  )
  const lock = JSON.parse(
    readFileSync(join(root, 'scripts/package-lock.json'), 'utf8')
  )
  assert.equal(manifest.private, true)
  // smol-toml serves the Axum container helpers that share this install.
  assert.deepEqual(Object.keys(manifest.dependencies), ['smol-toml', 'yaml'])
  for (const [name, version] of Object.entries(manifest.dependencies)) {
    assert.match(version, /^\d+\.\d+\.\d+$/)
    assert.equal(lock.packages[`node_modules/${name}`].version, version)
    assert.match(lock.packages[`node_modules/${name}`].integrity, /^sha512-/)
  }
})

test('tooling install failure prevents the Node guard from running', (t) => {
  const step = host.steps.find((candidate) =>
    candidate.run?.includes(toolingTest)
  )
  assert.ok(step)
  const directory = mkdtempSync(join(tmpdir(), 'edgezero-tooling-bootstrap-'))
  t.after(() => rmSync(directory, { recursive: true, force: true }))
  const calls = join(directory, 'calls.jsonl')
  for (const executable of ['npm', 'node']) {
    writeFileSync(
      join(directory, executable),
      `#!${process.execPath}
const fs = require("node:fs");
fs.appendFileSync(process.env.TOOLING_CALLS, JSON.stringify([${JSON.stringify(executable)}, ...process.argv.slice(2)]) + "\\n");
process.exit(${JSON.stringify(executable)} === "npm" ? Number(process.env.INSTALL_STATUS) : 0);
`,
      { mode: 0o755 }
    )
  }
  for (const status of [37, 0]) {
    writeFileSync(calls, '')
    const result = spawnSync(
      '/bin/bash',
      ['-euo', 'pipefail', '-c', step.run],
      {
        encoding: 'utf8',
        env: {
          ...process.env,
          PATH: directory,
          TOOLING_CALLS: calls,
          INSTALL_STATUS: String(status),
        },
        timeout: 10_000,
      }
    )
    assert.equal(result.status, status, result.stderr || result.error?.message)
    const recorded = readFileSync(calls, 'utf8')
      .trim()
      .split('\n')
      .map(JSON.parse)
    assert.deepEqual(
      recorded,
      status === 0
        ? [toolingInstall.split(' '), toolingTest.split(' ')]
        : [toolingInstall.split(' ')]
    )
  }
})

test('cross-runtime fixtures and acceptance assets have one integration-test home', () => {
  const home = join(root, 'crates/edgezero-test-harness')
  for (const path of [
    'fixtures/reusable-app/Cargo.toml',
    'fixtures/request-fidelity/Cargo.toml',
    'acceptance/outbound-cutover-cases.json',
    'acceptance/ts-outbound-qualification-runbook.md',
  ]) {
    assert.ok(existsSync(join(home, path)), path)
  }
  for (const path of [
    'tests/fixtures/reusable-app',
    'tests/fixtures/request-fidelity',
  ]) {
    assert.equal(existsSync(join(root, path)), false, path)
  }
})

test('every adapter uses the same CI and local integration suite entrypoint', () => {
  const launcher = 'scripts/test_integration.sh'
  assert.ok(existsSync(join(root, launcher)))
  assert.equal(
    existsSync(join(root, 'scripts/smoke_test_reusable_app.sh')),
    false
  )
  const local = readFileSync(join(root, 'scripts/run_tests.sh'), 'utf8')
  assert.doesNotMatch(
    local,
    /check_adapter_feature_matrix\.sh (cloudflare|fastly|spin) wasm32-/
  )
  for (const adapter of ['axum', 'fastly', 'cloudflare', 'spin']) {
    const invocation = `${launcher} --adapter ${adapter} --suite ci`
    assert.ok(local.includes(invocation), invocation)
  }
  const invocation = `${launcher} --adapter \${{ matrix.adapter }} --suite ci`
  assert.equal(
    adapters.steps.filter((step) => step.run?.includes(invocation)).length,
    1
  )
  assert.ok(
    host.steps.some(
      (step) =>
        step.if === "matrix.suite == 'axum'" &&
        step.run?.includes(`${launcher} --adapter axum --suite ci`)
    )
  )
})

test('explicit Cargo caches are the sole owners in both workflows', () => {
  for (const flow of [tests, format]) {
    for (const job of Object.values(flow.jobs)) {
      const setups = job.steps.filter((s) =>
        s.uses?.startsWith('actions-rust-lang/setup-rust-toolchain@')
      )
      if (!setups.length) continue
      assert.equal(setups.length, 1)
      assert.equal(setups[0].with.cache, 'false', job.name)
      assert.equal(
        job.steps.filter(
          (s) =>
            s.uses === 'actions/cache@v5' &&
            s.with.path.includes('~/.cargo/registry/')
        ).length,
        1
      )
    }
  }
})

test('identical rustdoc and outbound/dependency audits execute only in the workspace host', () => {
  for (const token of [
    'cargo doc --offline --locked --workspace --all-features --no-deps',
    'bash scripts/check_outbound_legacy_api.sh',
    'node scripts/check_outbound_docs_contract.mjs',
    'scripts/test_integration.sh check',
  ]) {
    const owners = [tests, format].flatMap((flow) =>
      Object.values(flow.jobs).flatMap((job) =>
        job.steps.filter((s) => s.run?.includes(token))
      )
    )
    assert.equal(owners.length, 1, token)
    assert.ok(host.steps.includes(owners[0]), token)
    assert.equal(owners[0].if, "matrix.suite == 'workspace'", token)
    if (token.startsWith('cargo doc')) {
      assert.equal(owners[0].env.RUSTDOCFLAGS, '-D warnings')
    }
  }
  assert.ok(
    host.steps.some((s) =>
      s.run?.includes('node --test scripts/ci_tooling.test.mjs')
    )
  )
})

test('consolidated static checks follow every locked dependency fetch', () => {
  const check = host.steps.findIndex((step) =>
    step.run?.includes('scripts/test_integration.sh check')
  )
  assert.ok(check >= 0)
  assert.equal(
    host.steps[check].run,
    'CARGO_NET_OFFLINE=true scripts/test_integration.sh check'
  )
  const fetches = [
    'cargo fetch --locked',
    'cargo fetch --locked --manifest-path examples/app-demo/Cargo.toml',
    'cargo fetch --locked --manifest-path crates/edgezero-test-harness/fixtures/reusable-app/Cargo.toml',
    'cargo fetch --locked --manifest-path crates/edgezero-test-harness/Cargo.toml',
  ]
  for (const command of fetches) {
    const fetch = host.steps.findIndex((step) =>
      step.run?.split('\n').some((line) => line.trim() === command)
    )
    assert.ok(fetch >= 0 && fetch < check, command)
  }
  for (const path of [
    'check_brotli_dependency_contract.mjs',
    'check_flate_dependency_contract.mjs',
    'check_serde_json_map_contract.mjs',
    'check_forwarding_example.mjs',
    'check_forwarding_example.test.mjs',
  ]) {
    assert.ok(
      !readFileSync(join(root, '.github/workflows/test.yml'), 'utf8').includes(
        path
      ),
      path
    )
  }
})

test('only pull request runs share a concurrency group and cancel each other', () => {
  const codeql = workflow(join(root, '.github/workflows/codeql.yml'))
  for (const [name, { concurrency }] of Object.entries({
    tests,
    format,
    codeql,
  })) {
    assert.deepEqual(
      concurrency,
      {
        group:
          "${{ github.workflow }}-${{ github.event_name == 'pull_request' && github.ref || github.run_id }}",
        'cancel-in-progress': "${{ github.event_name == 'pull_request' }}",
      },
      name
    )
  }
})

test('Axum feature sets are linted in the format job, not a separate runner', () => {
  const step = format.jobs.format.steps.find(
    (candidate) =>
      candidate.name === 'Run cargo clippy (axum adapter feature sets)'
  )
  for (const features of ['axum', 'axum,test-utils']) {
    assert.ok(
      step.run.includes(
        `cargo clippy --locked -p edgezero-adapter-axum --no-default-features --features ${features} --all-targets -- -D warnings`
      ),
      features
    )
  }
  const native = format.jobs.format.steps.find(
    (candidate) =>
      candidate.name === 'Run cargo clippy (native lifecycle fixtures)'
  )
  assert.match(
    native.run,
    /-p fixture-core -p fixture-axum --all-targets -- -D warnings/
  )
  assert.deepEqual(
    format.jobs['adapter-clippy'].strategy.matrix.include.map(
      (entry) => entry.adapter
    ),
    ['cloudflare', 'fastly', 'spin']
  )
})

test('advisory AWS emulator runs on pushes and on PRs that change its inputs', () => {
  const scope = tests.jobs['native-aws-emulator-scope']
  const emulator = tests.jobs['native-aws-emulator']
  assert.equal(scope.if, "github.event_name == 'pull_request'")
  assert.equal(scope.outputs.changed, '${{ steps.paths.outputs.changed }}')
  assert.equal(emulator.needs, 'native-aws-emulator-scope')
  assert.equal(
    emulator.if,
    "${{ !cancelled() && (github.event_name == 'push' || needs.native-aws-emulator-scope.outputs.changed == 'true') }}"
  )
  const paths = scope.steps.find((step) => step.id === 'paths').run
  for (const path of [
    "crates/ ':(exclude)crates/edgezero-test-harness/'",
    'scripts/run_native_aws_integration.mjs',
    'scripts/native_aws_test_admin.mjs',
    'scripts/run_test_nonzero.sh',
    '.github/workflows/test.yml',
    '.tool-versions Cargo.toml Cargo.lock',
    '.cargo/config.toml .cargo/config',
  ]) {
    assert.ok(paths.includes(path), path)
  }
})

test('adapter Clippy caches cover both isolated fixture build roots', () => {
  const cache = format.jobs['adapter-clippy'].steps.find(
    (step) => step.uses === 'actions/cache@v5'
  )
  for (const path of [
    'crates/edgezero-test-harness/fixtures/reusable-app/target/',
    'crates/edgezero-test-harness/fixtures/request-fidelity/target/',
  ]) {
    assert.ok(cache.with.path.split('\n').includes(path), path)
  }
})

test('Fastly fixture Clippy lints every feature-gated binary and module', () => {
  const step = format.jobs['adapter-clippy'].steps.find(
    (candidate) =>
      candidate.name === 'Clippy ${{ matrix.adapter }} lifecycle fixture'
  )
  assert.match(
    step.run,
    /if \[\[ "\$\{ADAPTER\}" == fastly \]\]; then\n\s+feature_args=\(--all-features\)\n\s*fi/
  )
  assert.match(
    step.run,
    /"\$\{feature_args\[@\]\}" --all-targets -- -D warnings/
  )
})

test('required host/check names stay intact and the aggregate fails closed', () => {
  assert.deepEqual(host.strategy.matrix.suite, [
    'workspace',
    'cli',
    'axum',
    'app-demo',
  ])
  assert.equal(host.name, '${{ matrix.suite }} tests')
  assert.equal(adapters.name, '${{ matrix.adapter }} wasm tests')
  assert.equal(format.jobs.format.name, 'cargo fmt')
  const aggregate = tests.jobs['cargo-test']
  assert.equal(aggregate.name, 'cargo test')
  assert.equal(aggregate.needs, 'host-tests')
  assert.equal(aggregate.if, 'always()')
  const gate = aggregate.steps.at(-1)
  assert.equal(gate.env.HOST_TESTS_RESULT, '${{ needs.host-tests.result }}')
  for (const result of ['success', 'failure', 'cancelled', 'skipped', '']) {
    const actual = spawnSync('bash', ['-euo', 'pipefail', '-c', gate.run], {
      env: { ...process.env, HOST_TESTS_RESULT: result },
    })
    assert.equal(actual.status, result === 'success' ? 0 : 1, result)
  }
})

test('Viceroy caches are isolated, exact-keyed, and never gate readiness execution', () => {
  const stock = adapters.steps.find(
    (s) => s.name === 'Cache pinned stock Viceroy'
  )
  const repair = adapters.steps.find(
    (s) => s.name === 'Cache isolated Viceroy readiness build'
  )
  assert.ok(stock, 'stock executable needs a dedicated cache')
  assert.ok(repair, 'repair inputs/artifacts need a dedicated cache')
  assert.equal(stock.with.path, '${{ runner.temp }}/viceroy-stock')
  assert.equal(repair.with.path, '${{ runner.temp }}/viceroy-readiness')
  for (const [cache, key] of [
    [stock, 'stock-key'],
    [repair, 'repair-key'],
  ]) {
    assert.equal(cache.uses, 'actions/cache@v5')
    assert.equal(cache.if, "matrix.adapter == 'fastly'")
    assert.equal(cache.with['restore-keys'], undefined)
    assert.ok(cache.with.key.includes('runner.os'))
    assert.ok(cache.with.key.includes('runner.arch'))
    assert.ok(cache.with.key.includes(`steps.viceroy-version.outputs.${key}`))
  }
  assert.equal(
    adapters.env.VICEROY_REVISION,
    'cc939fe9313e5462bbacba73ed4130c0a0e380ab'
  )
  assert.equal(
    adapters.env.VICEROY_LOCK_SHA256,
    'b21765b918ab7884ec04ba7aa84789abf4803e7195685c63159d99c2b4264abb'
  )
  assert.equal(
    adapters.env.VICEROY_PATCH_SHA256,
    'a88bed3be799828a008cb0c469ad5aea7fa797a24efead5afae8d201b87798db'
  )
  assert.equal(
    adapters.env.VICEROY_PATCH_SHA256,
    createHash('sha256')
      .update(
        readFileSync(
          new URL(
            '../patches/viceroy/0.23.0-body-readiness.patch',
            import.meta.url
          )
        )
      )
      .digest('hex')
  )
  for (const mode of ['keys', 'stock', 'repair']) {
    const step = adapters.steps.find((s) =>
      s.run?.includes(`bash scripts/ci_viceroy.sh ${mode}`)
    )
    assert.ok(step, mode)
    assert.equal(step.if, "matrix.adapter == 'fastly'", mode)
    assert.equal(step['continue-on-error'], undefined)
  }
})

function fixture(t) {
  assert.ok(
    existsSync(helper),
    'CI Viceroy helper must validate cache identities and run regressions'
  )
  const directory = mkdtempSync(join(tmpdir(), 'edgezero-ci-tooling-'))
  t.after(() => rmSync(directory, { recursive: true, force: true }))
  const bin = join(directory, 'bin')
  const workspace = join(directory, 'workspace')
  const upstream = join(directory, 'upstream')
  const temp = join(directory, 'runner')
  for (const path of [
    bin,
    workspace,
    upstream,
    temp,
    join(workspace, 'scripts'),
    join(upstream, 'src'),
    join(workspace, 'patches/viceroy'),
  ]) {
    mkdirSync(path, { recursive: true })
  }
  writeFileSync(
    join(workspace, '.tool-versions'),
    'rust 1.100.1\nviceroy 0.23.0\n'
  )
  copyFileSync(
    join(root, 'scripts/run_test_nonzero.sh'),
    join(workspace, 'scripts/run_test_nonzero.sh')
  )
  writeFileSync(join(upstream, 'Cargo.lock'), 'fixture lock\n')
  writeFileSync(join(upstream, 'Cargo.toml'), 'fixture manifest\n')
  writeFileSync(join(upstream, 'src/body.rs'), 'stock body\n')
  const git = (...args) => command('git', ['-C', upstream, ...args])
  git('init', '-q')
  git('config', '--local', 'commit.gpgSign', 'false')
  git('config', '--local', 'tag.gpgSign', 'false')
  git('add', '.')
  git(
    '-c',
    'user.name=CI Test',
    '-c',
    'user.email=ci@example.invalid',
    'commit',
    '-qm',
    'fixture'
  )
  git('tag', 'v0.23.0')
  const revision = git('rev-parse', 'HEAD')
  writeFileSync(join(upstream, 'src/body.rs'), 'repaired body\n')
  const patch = git('diff') + '\n'
  git('restore', 'src/body.rs')
  writeFileSync(
    join(workspace, 'patches/viceroy/0.23.0-body-readiness.patch'),
    patch
  )
  writeFileSync(
    join(bin, 'rustc'),
    '#!/usr/bin/env bash\nif [[ -n "${FAIL_RUSTC:-}" ]]; then exit 39; fi\nprintf "%s\\n" "${FAKE_RUSTC:-rustc 1.100.1 fixture}"\n',
    { mode: 0o755 }
  )
  writeFileSync(
    join(bin, 'uname'),
    '#!/usr/bin/env bash\nif [[ -n "${FAIL_UNAME:-}" ]]; then exit 40; fi\nprintf "%s\\n" "${FAKE_PLATFORM:-Linux x86_64}"\n',
    { mode: 0o755 }
  )
  writeFileSync(
    join(bin, 'rustup'),
    `#!${process.execPath}
const fs = require("node:fs");
const args = process.argv.slice(2), env = process.env;
fs.appendFileSync(env.CARGO_LOG, JSON.stringify({ tool: "rustup", args, cwd: process.cwd(), toolchain: env.RUSTUP_TOOLCHAIN }) + "\\n");
if (env.FAIL_COMMAND === "rustup") process.exit(37);
`,
    { mode: 0o755 }
  )
  writeFileSync(
    join(bin, 'cargo'),
    `#!${process.execPath}
const fs = require("node:fs"), path = require("node:path");
const args = process.argv.slice(2), env = process.env;
fs.appendFileSync(env.CARGO_LOG, JSON.stringify({ args, home: env.CARGO_HOME, target: env.CARGO_TARGET_DIR }) + "\\n");
if (env.FAIL_COMMAND === args[0] && (!env.FAIL_FILTER || args.includes(env.FAIL_FILTER))) process.exit(37);
if (args[0] === "--version") { console.log("cargo 1.100.1 fixture"); process.exit(0); }
if (args[0] === "install") {
  const root = args[args.indexOf("--root") + 1];
  fs.mkdirSync(path.join(root, "bin"), { recursive: true });
  fs.writeFileSync(path.join(root, "bin/viceroy"), "#!/usr/bin/env bash\\necho 'viceroy " + (env.INSTALLED_VERSION || "0.23.0") + "'\\n", { mode: 0o755 });
} else if (args[0] === "test") {
  const names = ["body::tests::readiness_preserves_bytes_without_polling_the_source_again", "body::tests::readiness_preserves_between_bytes_timeout_without_repolling_source", "body::tests::readiness_empty_frames_yield_to_the_selection_timer", "body::tests::readiness_decoder_no_output_yields_to_the_selection_timer", "config::backends::timeout_tests::configured_timeout_readback_preserves_values_and_rejects_absence_or_overflow", "object_store::tests::test_kv_store_concurrent_conditional_inserts_have_one_winner", "object_store::tests::test_kv_store_generation_match_requires_live_item"];
  if (!env.ZERO_TESTS) {
    for (const name of names) console.log(name + (args.includes("--list") ? ": test" : ""));
    if (!args.includes("--list") && !env.MISSING_PASS) {
      for (const name of names) if (name !== env.MISSING_NAME) console.log("test " + name + " ... ok");
    }
  }
  if (!args.includes("--list")) console.log("test result: ok. " + (env.ZERO_TESTS ? 0 : 6) + " passed; 0 failed; 0 ignored;");
} else if (args[0] === "build") {
  fs.mkdirSync(path.join(env.CARGO_TARGET_DIR, "debug"), { recursive: true });
  fs.writeFileSync(path.join(env.CARGO_TARGET_DIR, "debug/viceroy"), "repaired executable", { mode: 0o755 });
  if (env.MUTATE_STOCK) fs.appendFileSync(path.join(env.RUNNER_TEMP, "viceroy-stock/bin/viceroy"), "# mutated\\n");
} else if (args[0] !== "fetch") process.exit(99);
`,
    { mode: 0o755 }
  )
  const env = {
    ...process.env,
    PATH: `${bin}:${process.env.PATH}`,
    GITHUB_WORKSPACE: workspace,
    RUNNER_TEMP: temp,
    GITHUB_OUTPUT: join(directory, 'output'),
    GITHUB_PATH: join(directory, 'path'),
    CARGO_LOG: join(directory, 'cargo.jsonl'),
    VICEROY_REVISION: revision,
    VICEROY_LOCK_SHA256: digest('fixture lock\n'),
    VICEROY_PATCH_SHA256: digest(patch),
    GIT_CONFIG_COUNT: '1',
    GIT_CONFIG_KEY_0: `url.${upstream}.insteadOf`,
    GIT_CONFIG_VALUE_0: 'https://github.com/fastly/Viceroy.git',
  }
  function run(mode, extra = {}) {
    writeFileSync(env.GITHUB_OUTPUT, '')
    return spawnSync('bash', [helper, mode], {
      encoding: 'utf8',
      env: { ...env, ...extra },
    })
  }
  function ok(mode, extra = {}) {
    const result = run(mode, extra)
    assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`)
    return readFileSync(env.GITHUB_OUTPUT, 'utf8')
  }
  const calls = () =>
    readFileSync(env.CARGO_LOG, 'utf8').trim().split('\n').map(JSON.parse)
  const stock = join(temp, 'viceroy-stock/bin/viceroy')
  return { directory, workspace, temp, env, run, ok, calls, stock }
}

test('stock cache miss installs locked pin; verified hit preserves the exact binary', (t) => {
  const f = fixture(t)
  f.ok('stock')
  const before = readFileSync(f.stock)
  f.ok('stock')
  const installs = f.calls().filter((c) => c.args[0] === 'install')
  assert.equal(installs.length, 1)
  assert.ok(installs[0].args.includes('--locked'))
  assert.ok(installs[0].args.includes('=0.23.0'))
  assert.deepEqual(readFileSync(f.stock), before)
  assert.ok(
    readFileSync(f.env.GITHUB_PATH, 'utf8').includes(
      join(f.temp, 'viceroy-stock/bin')
    )
  )
})

for (const damage of ['binary', 'version', 'identity', 'compiler']) {
  test(`stock cache revalidates ${damage} rather than trusting a cache hit`, (t) => {
    const f = fixture(t)
    f.ok('stock')
    if (damage === 'binary')
      writeFileSync(f.stock, "#!/bin/sh\necho 'viceroy 0.23.0'\n# changed\n")
    if (damage === 'version') {
      writeFileSync(f.stock, "#!/bin/sh\necho 'viceroy 0.23.00'\n")
      writeFileSync(
        join(f.temp, 'viceroy-stock/executable.sha256'),
        digest(readFileSync(f.stock)) + '\n'
      )
    }
    if (damage === 'identity')
      rmSync(join(f.temp, 'viceroy-stock/inputs.sha256'))
    f.ok(
      'stock',
      damage === 'compiler' ? { FAKE_RUSTC: 'rustc different compiler' } : {}
    )
    assert.equal(f.calls().filter((c) => c.args[0] === 'install').length, 2)
  })
}

test('repair refuses a pre-existing source directory and leaves it untouched', (t) => {
  const f = fixture(t)
  f.ok('stock')
  const source = join(f.temp, 'viceroy-readiness-source')
  mkdirSync(source)
  writeFileSync(join(source, 'keep'), 'local work\n')
  const result = f.run('repair')
  assert.notEqual(result.status, 0)
  assert.equal(readFileSync(join(source, 'keep'), 'utf8'), 'local work\n')
  assert.equal(f.calls().filter((c) => c.args[0] !== '--version').length, 1)
})

test('stock install failure or wrong installed version cannot publish a usable runtime', (t) => {
  const f = fixture(t)
  assert.equal(f.run('stock', { FAIL_COMMAND: 'install' }).status, 37)
  assert.notEqual(f.run('stock', { INSTALLED_VERSION: '0.23.00' }).status, 0)
  assert.equal(readFileSync(f.env.GITHUB_OUTPUT, 'utf8'), '')
  assert.equal(existsSync(f.env.GITHUB_PATH), false)
})

test('cache keys bind compiler/platform/upstream/lock/patch/profile, not test results', (t) => {
  const f = fixture(t)
  const original = f.ok('keys')
  const parse = (output) =>
    Object.fromEntries(
      output
        .trim()
        .split('\n')
        .map((line) => line.split('='))
    )
  const keys = parse(original)
  assert.match(keys['stock-key'], /^[a-f0-9]{64}$/)
  assert.match(keys['repair-key'], /^[a-f0-9]{64}$/)
  assert.notEqual(keys['stock-key'], keys['repair-key'])
  for (const changed of [
    { FAKE_RUSTC: 'rustc different compiler' },
    { FAKE_PLATFORM: 'Linux aarch64' },
    { RUSTFLAGS: '-C opt-level=1' },
    { CARGO_PROFILE_DEV_OPT_LEVEL: '2' },
  ]) {
    const next = parse(f.ok('keys', changed))
    for (const key of ['stock-key', 'repair-key'])
      assert.notEqual(next[key], keys[key])
  }
  for (const variable of ['VICEROY_REVISION', 'VICEROY_LOCK_SHA256']) {
    assert.notEqual(
      parse(f.ok('keys', { [variable]: 'different' }))['repair-key'],
      keys['repair-key']
    )
  }
  const patch = join(f.workspace, 'patches/viceroy/0.23.0-body-readiness.patch')
  const modified = readFileSync(patch, 'utf8') + '\n'
  writeFileSync(patch, modified)
  assert.notEqual(
    parse(f.ok('keys', { VICEROY_PATCH_SHA256: digest(modified) }))[
      'repair-key'
    ],
    keys['repair-key']
  )
  const source = readFileSync(helper, 'utf8')
  assert.match(source, /profile=dev debug=0 incremental=0/)
})

for (const [failure, status] of [
  [{ FAIL_RUSTC: '1' }, 39],
  [{ FAIL_COMMAND: '--version' }, 37],
  [{ FAIL_UNAME: '1' }, 40],
]) {
  test(`cache keys reject incomplete toolchain/platform identity ${JSON.stringify(failure)}`, (t) => {
    const f = fixture(t)
    assert.equal(f.run('keys', failure).status, status)
    assert.equal(readFileSync(f.env.GITHUB_OUTPUT, 'utf8'), '')
  })
}

test('repair miss and hit both execute guarded regressions and build without changing stock', (t) => {
  const f = fixture(t)
  f.ok('stock')
  const before = readFileSync(f.stock)
  for (let run = 1; run <= 2; run++) {
    assert.match(
      f.ok('repair'),
      /executable=.*viceroy-readiness\/target\/debug\/viceroy/
    )
    const executed = f
      .calls()
      .filter((c) => c.args[0] === 'test' && !c.args.includes('--list'))
    assert.equal(executed.length, run)
    for (const call of executed) {
      assert.equal(call.home, join(f.temp, 'viceroy-readiness/cargo-home'))
      assert.equal(call.target, join(f.temp, 'viceroy-readiness/target'))
      assert.ok(
        call.args.includes('--offline') && call.args.includes('--locked')
      )
    }
    assert.equal(f.calls().filter((c) => c.args[0] === 'build').length, run)
    const targets = f.calls().filter((c) => c.tool === 'rustup')
    assert.equal(targets.length, run)
    for (const call of targets) {
      assert.deepEqual(call.args, ['target', 'add', 'wasm32-unknown-unknown'])
      assert.equal(
        call.cwd,
        join(realpathSync(f.temp), 'viceroy-readiness-source')
      )
      assert.equal(call.toolchain, '1.100.1')
    }
    const log = f.calls()
    assert.ok(
      log.findLastIndex((c) => c.tool === 'rustup') <
        log.findLastIndex(
          (c) => c.args[0] === 'test' && !c.args.includes('--list')
        ),
      'the adapter target is installed before the regression build'
    )
    assert.deepEqual(readFileSync(f.stock), before)
  }
})

for (const failure of [
  { FAIL_COMMAND: 'rustup' },
  { FAIL_COMMAND: 'fetch' },
  { FAIL_COMMAND: 'test', FAIL_FILTER: '--lib' },
  { FAIL_COMMAND: 'build' },
  { ZERO_TESTS: '1' },
  { MISSING_PASS: '1' },
  {
    MISSING_NAME:
      'config::backends::timeout_tests::configured_timeout_readback_preserves_values_and_rejects_absence_or_overflow',
  },
  { MUTATE_STOCK: '1' },
]) {
  test(`warm repair fails closed for ${JSON.stringify(failure)}`, (t) => {
    const f = fixture(t)
    f.ok('stock')
    f.ok('repair')
    const result = f.run('repair', failure)
    assert.equal(result.status, failure.FAIL_COMMAND ? 37 : 1, result.stderr)
    assert.equal(readFileSync(f.env.GITHUB_OUTPUT, 'utf8'), '')
  })
}

for (const variable of [
  'VICEROY_REVISION',
  'VICEROY_LOCK_SHA256',
  'VICEROY_PATCH_SHA256',
]) {
  test(`repair rejects mismatched ${variable} before testing or publishing`, (t) => {
    const f = fixture(t)
    f.ok('stock')
    assert.notEqual(f.run('repair', { [variable]: '0'.repeat(64) }).status, 0)
    assert.equal(f.calls().filter((c) => c.args[0] === 'test').length, 0)
    assert.equal(readFileSync(f.env.GITHUB_OUTPUT, 'utf8'), '')
  })
}

// Runs scripts/ci_gates.sh with an `act` that lists `jobs`, records the
// arguments of each run and prints `log`, where JOB is the job it runs, and with
// a `gh` that has no login.
function runGates(t, jobs, args, { env = {}, log = succeeded } = {}) {
  const directory = mkdtempSync(join(tmpdir(), 'edgezero-ci-gates-'))
  t.after(() => rmSync(directory, { recursive: true, force: true }))
  const calls = join(directory, 'calls')
  writeFileSync(join(directory, 'log'), log)
  writeFileSync(
    join(directory, 'act'),
    `#!/bin/sh
case " $* " in
  *' --list '*) echo 'Stage Job'; for job in ${jobs.join(' ')}; do echo "0 $job"; done ;;
  *)
    printf '%s\\n' "$@" >>'${calls}'; echo --end-- >>'${calls}'
    while [ "$1" != -j ]; do shift; done
    sed "s/JOB/$2/" '${join(directory, 'log')}' ;;
esac
`,
    { mode: 0o755 }
  )
  writeFileSync(join(directory, 'gh'), '#!/bin/sh\nexit 1\n', { mode: 0o755 })
  const result = spawnSync(
    'bash',
    [join(root, 'scripts/ci_gates.sh'), '--all', ...args],
    {
      encoding: 'utf8',
      env: {
        PATH: `${directory}:${process.env.PATH}`,
        HOME: directory,
        XDG_CACHE_HOME: directory,
        ...env,
      },
      timeout: 30_000,
    }
  )
  const recorded = existsSync(calls) ? readFileSync(calls, 'utf8') : ''
  return {
    ...result,
    runs: recorded
      .split('--end--\n')
      .slice(0, -1)
      .map((call) => call.trimEnd().split('\n')),
  }
}

// What act 0.2.99 prints with --log-prefix-job-id.
const succeeded = '[JOB] 🏁  Job succeeded\n'

function gateRuns(t, jobs, args, env) {
  const result = runGates(t, jobs, args, { env })
  assert.equal(result.status, 0, result.stdout + result.stderr)
  return result.runs
}

function daemonSockets(call) {
  return call.filter(
    (_, index) => call[index - 1] === '--container-daemon-socket'
  )
}

test('ci-gates gives an ordinary job no Docker socket', (t) => {
  for (const flags of [[], ['--with-docker-jobs']]) {
    const runs = gateRuns(t, ['format'], [...flags, 'format.yml'])
    assert.equal(runs.length, 1)
    assert.deepEqual(daemonSockets(runs[0]), ['-'])
  }
})

test('ci-gates gives the Docker socket only to Docker jobs, only when asked', (t) => {
  const jobs = ['host-tests', 'native-aws-emulator']
  const socket = { DOCKER_HOST: 'unix:///run/user/1000/docker.sock' }
  const skipped = gateRuns(t, jobs, ['test.yml'], socket)
  assert.deepEqual(skipped.map(daemonSockets), [['-']])
  const optedIn = gateRuns(t, jobs, ['--with-docker-jobs', 'test.yml'], socket)
  assert.deepEqual(optedIn.map(daemonSockets), [['-'], [socket.DOCKER_HOST]])
})

test('ci-gates passes only a job that act ran', (t) => {
  for (const [log, status, row] of [
    [succeeded, 0, /^format\.yml +format +pass$/m],
    ['', 0, /^format\.yml +format +skip \(/m],
    // The job it needs ran, and a step printed the same words.
    [
      '[scope] 🏁  Job succeeded\n[JOB]   | 🏁  Job succeeded\n',
      0,
      /^format\.yml +format +skip \(/m,
    ],
    [
      '[JOB] 🚧  Skipping unsupported platform -- Try running with `-P ubuntu-26.04=...`\n',
      1,
      /^format\.yml +format +FAIL \(\.actrc maps no image/m,
    ],
  ]) {
    const result = runGates(t, ['format'], ['format.yml'], { log })
    assert.equal(result.status, status, result.stdout + result.stderr)
    assert.match(result.stdout, row)
  }
})

test('every pull-request workflow runs under ci-gates on a mapped runner, or is listed as left out', () => {
  const read = (path) => readFileSync(join(root, path), 'utf8')
  const selected = /\|\| workflows=\((.+)\)$/m
    .exec(read('scripts/ci_gates.sh'))[1]
    .split(' ')
  const [, leftOut] = /Never selected: ([^]+?\))\.$/m.exec(
    read('.github/act/skip.txt')
  )
  const mapped = [...read('.actrc').matchAll(/^-P ([^=]+)=/gm)].map((m) => m[1])
  for (const file of readdirSync(join(root, '.github/workflows'))) {
    const { on, jobs } = workflow(join(root, '.github/workflows', file))
    if (!selected.includes(file)) {
      if ('pull_request' in on) assert.ok(leftOut.includes(file), file)
      continue
    }
    for (const [id, job] of Object.entries(jobs)) {
      assert.ok(
        mapped.includes(job['runs-on']),
        `${file} ${id}: ${job['runs-on']}`
      )
    }
  }
})

test('scope steps compare the whole pull request, on GitHub and under ci-gates', (t) => {
  const directory = mkdtempSync(join(tmpdir(), 'edgezero-scope-'))
  t.after(() => rmSync(directory, { recursive: true, force: true }))
  const git = (...args) => {
    const identity = ['-c', 'user.name=t', '-c', 'user.email=t@example.invalid']
    const result = spawnSync('git', [...identity, ...args], {
      cwd: directory,
      encoding: 'utf8',
      env: { PATH: process.env.PATH, HOME: directory },
    })
    assert.equal(result.status, 0, result.stderr)
    return result.stdout.trim()
  }
  const commit = (file) => {
    writeFileSync(join(directory, file), file)
    git('add', file)
    git('commit', '-qm', file)
    return git('rev-parse', 'HEAD')
  }
  git('init', '-q', '-b', 'main')
  const base = commit('README.md')
  git('checkout', '-qb', 'change')
  commit('Cargo.toml')
  const head = commit('notes.md')
  git('checkout', '-q', 'main')
  git('merge', '-q', '--no-ff', '-m', 'merge', 'change')
  const merge = git('rev-parse', 'HEAD')
  for (const [file, job, output] of [
    ['deploy-action.yml', 'cache-smoke-scope', 'cache-changed'],
    ['test.yml', 'native-aws-emulator-scope', 'changed'],
  ]) {
    const { jobs } = workflow(join(root, '.github/workflows', file))
    const script = jobs[job].steps.find((step) => step.id === 'paths').run
    const scope = (commitish, env = {}) => {
      git('checkout', '-q', commitish)
      const path = join(directory, '.git/output')
      const result = spawnSync('bash', ['-e', '-c', script], {
        cwd: directory,
        encoding: 'utf8',
        env: {
          PATH: process.env.PATH,
          EVENT_NAME: 'pull_request',
          GITHUB_OUTPUT: path,
          ...env,
        },
      })
      assert.equal(result.status, 0, result.stderr)
      return readFileSync(path, 'utf8').trim().split('\n').at(-1)
    }
    const local = { EDGEZERO__CI_GATES__BASE: base }
    assert.equal(scope(merge), `${output}=true`, file)
    assert.equal(scope(head, local), `${output}=true`, file)
    assert.equal(scope(base, local), `${output}=false`, file)
  }
})

test('ci-gates tells the workflows where the pull request starts', (t) => {
  const [run] = gateRuns(t, ['format'], ['format.yml'])
  const [name, base] = run[run.indexOf('--env') + 1].split('=')
  assert.equal(name, 'EDGEZERO__CI_GATES__BASE')
  assert.match(base, /^([0-9a-f]{40}|HEAD)$/)
})
