import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { spawnSync } from 'node:child_process'
import {
  chmodSync,
  mkdtempSync,
  mkdirSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { test } from 'node:test'
import { contextHash } from '../axum_container_helpers.mjs'
import {
  baseImages,
  hashContext,
  prepareInputs,
  verifyContext,
} from '../../examples/container-publishing/prepare_inputs.mjs'
import {
  artifact_ids,
  check_inputs,
} from '../../examples/container-publishing/verify_artifacts.mjs'

const root = new URL('../../', import.meta.url)
const workflow = readFileSync(
  new URL('examples/container-publishing/release.yml', root),
  'utf8'
)
const preparation = new URL(
  'examples/container-publishing/prepare_inputs.mjs',
  root
)
const sha256 = (value) => createHash('sha256').update(value).digest('hex')

function scratch(t) {
  const directory = mkdtempSync(join(tmpdir(), 'axum-publishing-test-'))
  t.after(() => rmSync(directory, { recursive: true, force: true }))
  return directory
}

function prepare(app, source) {
  return spawnSync(process.execPath, [preparation.pathname, app, source], {
    encoding: 'utf8',
    env: { ...process.env, GITHUB_SHA: 'a'.repeat(40) },
  })
}

test('application preparation hashes exactly the sorted committed context bytes', (t) => {
  const directory = scratch(t)
  const app = join(directory, 'context')
  mkdirSync(join(app, 'assets'), { recursive: true })
  const files = {
    'assets/message.txt': 'app asset\n',
    'assets/\uE000.txt': 'BMP filename\n',
    'assets/\u{10000}.txt': 'supplementary filename\n',
    'Cargo.lock': 'application-owned lock\n',
    Dockerfile: `  fRoM --platform=$BUILDPLATFORM debian@sha256:${'b'.repeat(64)} AS builder\n\tfrom gcr.io/distroless/cc-debian13:nonroot\n`,
    '.tool-versions': 'rust 1.95.0\n',
  }
  for (const [name, data] of Object.entries(files))
    writeFileSync(join(app, name), data)
  const source = join(directory, 'source.tar')
  writeFileSync(source, 'immutable git archive bytes')
  const fixtureHash = contextHash(app)
  const result = prepare(app, source)
  assert.equal(result.status, 0, result.stderr)
  const inputs = JSON.parse(readFileSync(join(app, 'fixture-inputs.json')))
  const context = createHash('sha256')
  const prefixed = (value) => {
    const length = Buffer.alloc(8)
    length.writeBigUInt64BE(BigInt(value.length))
    context.update(length).update(value)
  }
  for (const name of Object.keys(files).sort((a, b) =>
    Buffer.compare(Buffer.from(a), Buffer.from(b))
  )) {
    // Length-prefixed name, owner-executable flag byte, length-prefixed payload.
    prefixed(Buffer.from(name))
    context.update(Buffer.from([0]))
    prefixed(Buffer.from(files[name]))
  }
  assert.equal(inputs.context_sha256, context.digest('hex'))
  assert.equal(inputs.context_sha256, fixtureHash)
  assert.equal(inputs.context_sha256, hashContext(Object.entries(files)))
  assert.notEqual(
    prepare(app, source).status,
    0,
    'reserved receipt must not enter its own context hash'
  )
  assert.equal(inputs.source_sha256, sha256(readFileSync(source)))
  assert.equal(inputs.lock_sha256, sha256(files['Cargo.lock']))
  assert.equal(inputs.dockerfile_sha256, sha256(files.Dockerfile))
  assert.deepEqual(inputs.base_images, [
    `debian@sha256:${'b'.repeat(64)}`,
    'gcr.io/distroless/cc-debian13:nonroot',
  ])
  check_inputs(inputs, 'a'.repeat(40), '123-1')
  assert.equal(inputs.toolchain, files['.tool-versions'])
  assert.equal(inputs.revision, 'a'.repeat(40))
  assert.equal(inputs.dirty, false)
})

test('base extraction rejects unpinned bases regardless of instruction spelling or flags', () => {
  const pinned = `debian@sha256:${'b'.repeat(64)}`
  for (const instruction of [
    'FROM',
    'from',
    '  FrOm',
    '\tFROM\t--platform=$BUILDPLATFORM',
  ]) {
    const bases = baseImages(
      `${instruction} debian:latest AS tools\nFROM ${pinned}\n`
    )
    assert.deepEqual(bases, ['debian:latest', pinned])
    const inputs = {
      revision: 'a'.repeat(40),
      dirty: false,
      toolchain: 'rust 1.95.0\n',
      base_images: bases,
      ...Object.fromEntries(
        [
          'source_sha256',
          'context_sha256',
          'lock_sha256',
          'dockerfile_sha256',
        ].map((key) => [key, 'c'.repeat(64)])
      ),
    }
    assert.throws(
      () => check_inputs(inputs, inputs.revision, '123-1'),
      /Pinned base trace missing/
    )
  }
})

test('the scaffolded runtime base is accepted without a digest', () => {
  const template = readFileSync(
    new URL('crates/edgezero-cli/src/templates/root/Dockerfile.hbs', root),
    'utf8'
  )
  const runtime = baseImages(template).at(-1)
  assert.match(runtime, /^gcr\.io\/distroless\/[^@]+$/)
  const inputs = {
    revision: 'a'.repeat(40),
    dirty: false,
    toolchain: 'rust 1.95.0\n',
    base_images: [runtime],
    ...Object.fromEntries(
      [
        'source_sha256',
        'context_sha256',
        'lock_sha256',
        'dockerfile_sha256',
      ].map((key) => [key, 'c'.repeat(64)])
    ),
  }
  check_inputs(inputs, inputs.revision, '123-1')
})

test('context hashes and verification include the executable bit', (t) => {
  const directory = scratch(t)
  const app = join(directory, 'context')
  mkdirSync(app)
  const files = {
    'Cargo.lock': 'lock\n',
    Dockerfile: 'FROM gcr.io/distroless/cc-debian13:nonroot\n',
    '.tool-versions': 'rust 1.95.0\n',
    'run.sh': '#!/bin/sh\n',
  }
  for (const [name, data] of Object.entries(files))
    writeFileSync(join(app, name), data)
  chmodSync(join(app, 'run.sh'), 0o755)
  const source = join(directory, 'source.tar')
  writeFileSync(source, 'archive')
  const executable = contextHash(app)
  assert.notEqual(executable, hashContext(Object.entries(files)))
  assert.equal(
    executable,
    hashContext(
      Object.entries(files).map(([name, data]) => [
        name,
        { bytes: Buffer.from(data), executable: name === 'run.sh' },
      ])
    )
  )
  // Group/other bits are not part of the normalized mode.
  chmodSync(join(app, 'run.sh'), 0o700)
  assert.equal(contextHash(app), executable)
  const result = prepare(app, source)
  assert.equal(result.status, 0, result.stderr)
  assert.equal(
    JSON.parse(readFileSync(join(app, 'fixture-inputs.json'))).context_sha256,
    executable
  )
  verifyContext(app)
  chmodSync(join(app, 'run.sh'), 0o644)
  assert.throws(() => verifyContext(app), /Prepared context hash mismatch/)
  chmodSync(join(app, 'run.sh'), 0o755)
  verifyContext(app)
  writeFileSync(join(app, 'run.sh'), '#!/bin/sh\nexit 1\n')
  assert.throws(() => verifyContext(app), /Prepared context hash mismatch/)
})

test('context hashes distinguish embedded NUL bytes from file boundaries', () => {
  assert.notEqual(
    hashContext([['a', Buffer.from('x\0b\0y')]]),
    hashContext([
      ['a', Buffer.from('x')],
      ['b', Buffer.from('y')],
    ])
  )
  assert.notEqual(
    hashContext([['é', Buffer.from([0, 255])]]),
    hashContext([['é', Buffer.from([0, 254])]])
  )
  assert.equal(
    hashContext([
      ['b', 'two'],
      ['a', 'one'],
    ]),
    hashContext([
      ['a', 'one'],
      ['b', 'two'],
    ])
  )
})

function preparedApp(t) {
  const directory = scratch(t)
  const app = join(directory, 'context')
  mkdirSync(join(app, 'nested'), { recursive: true })
  for (const [name, content] of Object.entries({
    'Cargo.lock': '# locked\n',
    Dockerfile: 'FROM gcr.io/distroless/cc-debian13:nonroot\n',
    '.tool-versions': 'rust 1.95.0\n',
    'nested/fixture-inputs.json': 'nested app asset',
    'asset.bin': Buffer.from([0, 255, 0]),
  })) {
    writeFileSync(join(app, name), content)
  }
  const source = join(directory, 'source.tar')
  writeFileSync(source, 'immutable source')
  prepareInputs(app, source, 'a'.repeat(40))
  return { app, directory }
}

test('extracted context verification excludes only the root input receipt', (t) => {
  const { app } = preparedApp(t)
  verifyContext(app)
  const result = spawnSync(
    process.execPath,
    [preparation.pathname, '--verify', app],
    { encoding: 'utf8' }
  )
  assert.equal(result.status, 0, result.stderr)
  writeFileSync(
    join(app, 'nested/fixture-inputs.json'),
    'modified nested app asset'
  )
  assert.throws(() => verifyContext(app), /Prepared context hash mismatch/)
})

for (const mutation of ['changed', 'added', 'removed', 'symlink']) {
  test(`extracted context verification rejects ${mutation} input`, (t) => {
    const { app, directory } = preparedApp(t)
    const asset = join(app, 'asset.bin')
    if (mutation === 'changed') writeFileSync(asset, 'changed')
    else if (mutation === 'added') writeFileSync(join(app, 'extra'), 'extra')
    else {
      rmSync(asset)
      if (mutation === 'symlink') {
        writeFileSync(join(directory, 'outside'), Buffer.from([0, 255, 0]))
        symlinkSync(join(directory, 'outside'), asset)
      }
    }
    const result = spawnSync(
      process.execPath,
      [preparation.pathname, '--verify', app],
      { encoding: 'utf8' }
    )
    assert.notEqual(result.status, 0)
    assert.match(
      result.stderr,
      mutation === 'symlink'
        ? /must not contain links/
        : /Prepared context hash mismatch/
    )
  })
}

test('handoff verifies context before invoking the image builder', (t) => {
  const { app, directory } = preparedApp(t)
  writeFileSync(join(app, 'asset.bin'), 'changed after preparation')
  const env = join(directory, 'mocks.sh')
  writeFileSync(
    env,
    'docker() { if [[ "$1" == info ]]; then echo x86_64; else printf "%s\\n" "$*" >> "$DOCKER_EVENTS"; fi; }\n'
  )
  const events = join(directory, 'docker-events')
  const result = spawnSync(
    'bash',
    [
      new URL('scripts/test_axum_container_handoff.sh', root).pathname,
      'build',
      app,
      join(directory, 'output'),
      'linux/amd64',
      'a'.repeat(40),
      '123-1',
    ],
    {
      encoding: 'utf8',
      env: { ...process.env, BASH_ENV: env, DOCKER_EVENTS: events },
    }
  )
  assert.notEqual(result.status, 0)
  assert.match(result.stderr, /Prepared context hash mismatch/)
  assert.doesNotMatch(readFileSync(events, 'utf8'), /buildx (create|build)/)
})

test('application preparation rejects symlinked source instead of hashing external bytes', (t) => {
  const directory = scratch(t)
  const app = join(directory, 'context')
  mkdirSync(app)
  const outside = join(directory, 'outside')
  writeFileSync(outside, 'must not enter the build context')
  symlinkSync(outside, join(app, 'link'))
  const result = prepare(app, outside)
  assert.notEqual(result.status, 0)
  assert.match(result.stderr, /must not contain links/)
})

test('release protection fails closed unless every required setting is present', (t) => {
  const directory = scratch(t)
  const environment = {
    can_admins_bypass: false,
    protection_rules: [
      {
        type: 'required_reviewers',
        reviewers: [{ id: 1 }],
        prevent_self_review: true,
      },
    ],
  }
  const guard = workflow
    .match(/ {10}jq -e -n --slurpfile environment[\s\S]*?\n {12}}/)[0]
    .replace(/^ {10}/gm, '')
  function check(value, branch = { protected: true }) {
    writeFileSync(join(directory, 'environment.json'), JSON.stringify(value))
    writeFileSync(join(directory, 'branch.json'), JSON.stringify(branch))
    return spawnSync('bash', ['-euc', guard], {
      encoding: 'utf8',
      env: { ...process.env, RUNNER_TEMP: directory },
    })
  }
  assert.equal(check(environment).status, 0)
  for (const invalid of [
    {},
    { ...environment, can_admins_bypass: true },
    { ...environment, protection_rules: [] },
    {
      ...environment,
      protection_rules: [{ ...environment.protection_rules[0], reviewers: [] }],
    },
    {
      ...environment,
      protection_rules: [
        { ...environment.protection_rules[0], prevent_self_review: false },
      ],
    },
  ])
    assert.notEqual(check(invalid).status, 0)
  assert.notEqual(check(environment, { protected: false }).status, 0)
})

test('publisher merges child blobs without changing bytes and records exact index digest', (t) => {
  const directory = scratch(t)
  const work = join(directory, 'work')
  const output = join(directory, 'output')
  mkdirSync(output)
  for (const arch of ['amd64', 'arm64'])
    mkdirSync(join(work, arch, 'blobs/sha256'), { recursive: true })
  const shared = Buffer.from('shared layer bytes')
  const child = Buffer.from('arm64 config bytes')
  writeFileSync(join(work, 'amd64/blobs/sha256', sha256(shared)), shared)
  writeFileSync(join(work, 'arm64/blobs/sha256', sha256(shared)), shared)
  writeFileSync(join(work, 'arm64/blobs/sha256', sha256(child)), child)
  const index = Buffer.from('{"schemaVersion":2,"manifests":[]}\n')
  writeFileSync(join(output, 'index.json'), index)
  const publisher = readFileSync(
    new URL('examples/container-publishing/publish.sh', root),
    'utf8'
  )
  const merge = publisher.slice(
    publisher.indexOf('mkdir -p "$WORK/merged'),
    publisher.indexOf('\nAUTH=()\n')
  )
  function runMerge() {
    return spawnSync('bash', ['-euc', merge], {
      encoding: 'utf8',
      env: { ...process.env, WORK: work, OUTPUT: output },
    })
  }
  const result = runMerge()
  assert.equal(result.status, 0, result.stderr)
  assert.deepEqual(
    readFileSync(join(work, 'merged/blobs/sha256', sha256(shared))),
    shared
  )
  assert.deepEqual(
    readFileSync(join(work, 'merged/blobs/sha256', sha256(child))),
    child
  )
  assert.deepEqual(
    readFileSync(join(work, 'merged/blobs/sha256', sha256(index))),
    index
  )
  assert.equal(
    readFileSync(join(output, 'digest'), 'utf8'),
    `sha256:${sha256(index)}\n`
  )
  const descriptor = JSON.parse(readFileSync(join(work, 'merged/index.json')))
    .manifests[0]
  assert.equal(descriptor.digest, `sha256:${sha256(index)}`)
  assert.equal(descriptor.size, index.length)
  writeFileSync(
    join(work, 'arm64/blobs/sha256', sha256(shared)),
    'conflicting blob'
  )
  assert.notEqual(runMerge().status, 0)
})

test('Buildx setup reuses the daemon and the handoff alone creates the pinned builder', () => {
  const native = readFileSync(
    new URL('.github/workflows/axum-container.yml', root),
    'utf8'
  )
  for (const source of [native, workflow]) {
    const setup = source.match(
      / {6}- uses: docker\/setup-buildx-action@[^\n]+\n {8}with:\n((?: {10}[^\n]*\n)+)/
    )?.[1]
    assert.ok(setup, 'expected Buildx setup')
    assert.match(setup, /driver: docker\n/)
    assert.match(setup, /use: false\n/)
    assert.doesNotMatch(setup, /driver-opts:/)
    assert.doesNotMatch(source, /moby\/buildkit:/)
  }
  const handoff = readFileSync(
    new URL('scripts/test_axum_container_handoff.sh', root),
    'utf8'
  )
  assert.match(
    handoff,
    /docker buildx create .*--driver docker-container --driver-opt "image=\$BUILDKIT_IMAGE"/
  )
  assert.match(handoff, /docker buildx build --builder "\$BUILDER"/)
})

for (const [label, source] of [
  [
    'framework',
    readFileSync(new URL('.github/workflows/axum-container.yml', root), 'utf8'),
  ],
  ['application', workflow],
]) {
  test(`${label} artifact selection includes later pages and rejects cross-page duplicates`, (t) => {
    const directory = scratch(t)
    const first = {
      artifacts: Array.from({ length: 100 }, (_, index) => ({
        name: `unrelated-${index}`,
      })),
    }
    const accepted = ['amd64', 'arm64'].map((arch, index) => ({
      id: index + 1,
      name: `accepted-${arch}-123-1`,
      expired: false,
      digest: 'sha256:' + String(index + 1).repeat(64),
      workflow_run: { id: 123, head_sha: 'a'.repeat(40) },
    }))
    const pages = join(directory, 'pages.json'),
      firstPage = join(directory, 'first.json')
    writeFileSync(firstPage, JSON.stringify(first))
    const step = source.slice(source.indexOf('        id: artifacts\n'))
    const selection = step.slice(
      step.indexOf('        run: |\n') + '        run: |\n'.length,
      step.indexOf('      - uses: actions/download-artifact@')
    )
    const script = selection.replace(/^ {10}/gm, '')
    assert.match(script, /artifact-ids/)
    // Without a shell key or run defaults, Actions runs `bash --noprofile --norc -e {0}`:
    // no pipefail and no nounset. Exercise exactly that configuration.
    assert.doesNotMatch(
      step.slice(0, step.indexOf('        run: |\n')),
      /^\s+shell:/m
    )
    assert.doesNotMatch(source, /^defaults:/m)
    function select(duplicate = false, apiFailure = false) {
      // Same-run failure diagnostics share the run identity but must never be selected.
      const diagnostics = ['amd64', 'arm64'].map((arch, index) => ({
        ...accepted[index],
        id: 7 + index,
        name: `failed-${arch}-123-1`,
      }))
      writeFileSync(
        pages,
        JSON.stringify([
          first,
          { artifacts: [accepted[0], ...diagnostics] },
          {
            artifacts: [
              accepted[1],
              ...(duplicate ? [{ ...accepted[0], id: 3 }] : []),
            ],
          },
        ])
      )
      writeFileSync(join(directory, 'output'), '')
      return spawnSync(
        'bash',
        [
          '--noprofile',
          '--norc',
          '-e',
          '-c',
          `
        gh() {
          if [[ " $* " == *' --paginate '* && " $* " == *' --slurp '* ]]; then
            cat "$PAGES"
          else
            cat "$FIRST_PAGE"
          fi
          if [[ "$API_FAILURE" == true ]]; then return 1; fi
        }
        ${script}
      `,
        ],
        {
          cwd: root,
          encoding: 'utf8',
          timeout: 5000,
          env: {
            ...process.env,
            PAGES: pages,
            FIRST_PAGE: firstPage,
            API_FAILURE: String(apiFailure),
            RUNNER_TEMP: directory,
            GITHUB_REPOSITORY: 'owner/app',
            GITHUB_RUN_ID: '123',
            GITHUB_RUN_ATTEMPT: '1',
            GITHUB_SHA: 'a'.repeat(40),
            GITHUB_OUTPUT: join(directory, 'output'),
          },
        }
      )
    }
    const result = select()
    assert.ifError(result.error)
    assert.equal(result.status, 0, result.stderr)
    assert.equal(readFileSync(join(directory, 'output'), 'utf8'), 'ids=1,2\n')
    assert.equal(
      JSON.parse(readFileSync(join(directory, 'artifacts.json'))).artifacts
        .length,
      104
    )
    const duplicate = select(true)
    assert.ifError(duplicate.error)
    assert.notEqual(duplicate.status, 0)
    assert.match(duplicate.stderr, /Accepted artifacts missing or duplicated/)
    assert.equal(readFileSync(join(directory, 'output'), 'utf8'), '')
    const failedApi = select(false, true)
    assert.ifError(failedApi.error)
    assert.notEqual(failedApi.status, 0)
    assert.equal(readFileSync(join(directory, 'output'), 'utf8'), '')
  })
}

// Runs the shipping publisher on its loopback path, where every optional argument array
// is empty, with stub node and docker. Run this suite under Bash 3.2 as well.
for (const copyStatus of [0, 1]) {
  test(`loopback publisher reaches the registry with empty optional arrays, copy exit ${copyStatus}`, (t) => {
    const directory = scratch(t)
    const bin = join(directory, 'bin'),
      events = join(directory, 'events'),
      output = join(directory, 'release')
    for (const name of [
      bin,
      join(directory, 'amd64'),
      join(directory, 'arm64'),
    ])
      mkdirSync(name)
    const stub = (name, body) => {
      writeFileSync(join(bin, name), `#!/bin/sh\nset -eu\n${body}`)
      chmodSync(join(bin, name), 0o755)
    }
    const digest = 'printf "%s" "$1" | sha256sum | cut -d" " -f1'
    stub(
      'node',
      `digest() { ${digest}; }
printf 'node %s\\n' "$2" >> "$EVENTS"
platform=
for arg in "$@"; do case $arg in linux/*) platform=$arg ;; esac; done
case $2 in
  verify) printf '{"manifest_digest":"sha256:%s"}\\n' "$(digest "$platform")" ;;
  extract) mkdir -p "$4/blobs/sha256"; printf '%s' "$platform" > "$4/blobs/sha256/$(digest "$platform")" ;;
  index) printf '{"manifests":[]}' ;;
  tag-check) printf '{"state":"absent"}\\n' ;;
  *) exit 64 ;;
esac
`
    )
    stub(
      'docker',
      `digest() { ${digest}; }
printf 'docker' >> "$EVENTS"; for arg in "$@"; do printf ' <%s>' "$arg" >> "$EVENTS"; done; echo >> "$EVENTS"
for ref in "$@"; do :; done
case " $* " in *' copy '*) exit "$COPY_STATUS" ;; esac
for platform in linux/amd64 linux/arm64; do
  case $ref in *"@sha256:$(digest "$platform")") printf '%s' "$platform"; exit 0 ;; esac
done
cat "$INDEX"
`
    )
    const result = spawnSync(
      'bash',
      [
        new URL('examples/container-publishing/publish.sh', root).pathname,
        '127.0.0.1:5000/fixture',
        'fixture',
        join(directory, 'amd64'),
        join(directory, 'arm64'),
        output,
        'a'.repeat(40),
        '123-1',
      ],
      {
        encoding: 'utf8',
        timeout: 10000,
        env: {
          ...process.env,
          PATH: `${bin}:${process.env.PATH}`,
          EVENTS: events,
          INDEX: join(output, 'index.json'),
          COPY_STATUS: String(copyStatus),
          SCAN_POLICY: '',
          SCAN_EXCEPTIONS: '',
          REGISTRY_AUTH_FILE: '',
        },
      }
    )
    assert.ifError(result.error)
    assert.doesNotMatch(result.stderr, /unbound variable/)
    const calls = readFileSync(events, 'utf8')
    assert.match(calls, /^node tag-check$/m)
    assert.match(
      calls,
      /<copy> <--all> <--preserve-digests> <--dest-tls-verify=false> <oci:\/work\/merged:release> <docker:\/\/127\.0\.0\.1:5000\/fixture:fixture>/
    )
    assert.doesNotMatch(calls, /--authfile|auth\.json/)
    if (copyStatus === 0) {
      assert.equal(result.status, 0, result.stderr)
      assert.match(
        result.stdout,
        /^Published unchanged runtime children and index: 127\.0\.0\.1:5000\/fixture@sha256:[0-9a-f]{64}$/m
      )
      assert.equal(
        (calls.match(/<inspect> <--raw> <--tls-verify=false>/g) ?? []).length,
        4
      )
    } else {
      assert.notEqual(result.status, 0)
      assert.doesNotMatch(result.stdout, /Published/)
      assert.doesNotMatch(calls, /<inspect>/)
    }
  })
}

test('both workflows retain failure diagnostics under names artifact-ids never selects', () => {
  const native = readFileSync(
    new URL('.github/workflows/axum-container.yml', root),
    'utf8'
  )
  const temp = '${{ runner.temp }}/accepted/'
  for (const [label, source] of [
    ['framework', native],
    ['application', workflow],
  ]) {
    const upload = source.match(
      / {8}if: failure\(\)\n {8}uses: actions\/upload-artifact@[^\n]+\n {8}with:\n((?: {10}[^\n]*\n)+)/
    )?.[1]
    assert.ok(upload, `${label}: expected a failure-only diagnostics upload`)
    assert.match(
      upload,
      /^ {10}name: failed-\$\{\{ matrix\.arch \}\}-\$\{\{ github\.run_id \}\}-\$\{\{ github\.run_attempt \}\}\n/,
      label
    )
    for (const evidence of [
      '*.log',
      'scan.json',
      'scanner.json',
      'rust-advisories.json',
      'inputs.json',
    ]) {
      assert.ok(
        upload.includes(`${temp}${evidence}\n`),
        `${label}: ${evidence}`
      )
    }
    assert.doesNotMatch(
      upload,
      /image\.tar|provenance\.json|sbom\.json|receipt\.json/,
      label
    )
    assert.match(upload, /if-no-files-found: warn\n/, label)
  }
  const metadata = {
    artifacts: ['amd64', 'arm64'].map((arch, index) => ({
      id: index + 1,
      name: `failed-${arch}-123-1`,
      expired: false,
      digest: 'sha256:' + 'a'.repeat(64),
      workflow_run: { id: 123, head_sha: 'a'.repeat(40) },
    })),
  }
  assert.throws(
    () => artifact_ids(metadata, '123', '1'),
    /Accepted artifacts missing or duplicated/
  )
})

test('localhost index publication requires registry readiness', () => {
  const source = readFileSync(
    new URL('.github/workflows/axum-container.yml', root),
    'utf8'
  )
  const readiness = source.slice(
    source.indexOf('          for _ in $(seq 1 30);'),
    source.indexOf('          ./examples/container-publishing/publish.sh')
  )
  assert.match(readiness, /curl/)
  for (const [failures, ready, calls] of [
    [0, true, 2],
    [3, true, 5],
    [99, false, 31],
  ]) {
    const result = spawnSync(
      'bash',
      [
        '-euo',
        'pipefail',
        '-c',
        `
      port=12345
      calls=0
      curl() { calls=$((calls + 1)); [[ "$calls" -gt ${failures} ]]; }
      sleep() { :; }
      ${readiness}
      printf 'publish-ready %s\\n' "$calls"
    `,
      ],
      { encoding: 'utf8', timeout: 5000 }
    )
    assert.ifError(result.error)
    assert.equal(result.status === 0, ready, result.stderr)
    assert.equal(result.stdout, ready ? `publish-ready ${calls}\n` : '')
  }
})

test('application release uses the validated standalone Node version', () => {
  const version = readFileSync(new URL('.tool-versions', root), 'utf8').match(
    /^nodejs\s+(\S+)/m
  )[1]
  const pins = [
    ...workflow.matchAll(/^\s*node-version:\s*['"]?([0-9.]+)['"]?\s*$/gm),
  ]
  assert.equal(pins.length, 3, 'prepare, native and publish must each pin Node')
  for (const [, pin] of pins) assert.equal(pin, version)
})

test('container helper CI runs the prepared suite once and derives Node pins', () => {
  const native = readFileSync(
    new URL('.github/workflows/axum-container.yml', root),
    'utf8'
  )
  assert.doesNotMatch(native, /^\s*-\s+['"]?docs\//m)
  const suite =
    /\bnode\s+--test\s+scripts\/tests\/test_axum_container\*\.test\.mjs\b/g
  assert.equal([...native.matchAll(suite)].length, 1)
  assert.match(
    native,
    /AXUM_PREPARED_CONTEXT="\$RUNNER_TEMP\/fixture\/container-probe" \\\n\s+node --test scripts\/tests\/test_axum_container\*\.test\.mjs/
  )
  assert.doesNotMatch(native, /^\s*node-version:/m)
  assert.match(native, /node-version-file:\s*['"]?\.tool-versions['"]?(?:\s|$)/)
  assert.match(native, /^\s*-\s+['"]?scripts\/package\*\.json['"]?\s*$/m)
})

test('Axum static validation runs independently and gates handoff', () => {
  const native = readFileSync(
    new URL('.github/workflows/axum-container.yml', root),
    'utf8'
  )
  const paths = [
    'scripts/*axum_container*.sh',
    'scripts/axum_container*.mjs',
    'scripts/tests/*axum_container*.mjs',
    'examples/container-publishing/**',
    'examples/axum-deployment/**',
    'scripts/package*.json',
    '.github/actions/deploy-core/tests/check-action-pins.sh',
    '.github/zizmor.yml',
    'scripts/install-actionlint.sh',
    'scripts/install-yq.sh',
  ]
  for (const event of ['pull_request', 'push']) {
    const triggers = native.slice(0, native.indexOf('\npermissions:'))
    const block = triggers.split(`  ${event}:\n`)[1]?.split(/^ {2}\w+:/m)[0]
    assert.ok(block, `missing ${event} trigger`)
    const actual = [...block.matchAll(/^ {6}- (.+)$/gm)].map(([, path]) => path)
    for (const path of paths)
      assert.ok(
        actual.includes(path),
        `${event} container trigger must include ${path}`
      )
  }

  const checks = native.slice(
    native.indexOf('  static-checks:'),
    native.indexOf('\n  prepare:')
  )
  const prepare = native.slice(
    native.indexOf('  prepare:'),
    native.indexOf('\n  native:')
  )
  const builds = native.slice(
    native.indexOf('  native:'),
    native.indexOf('\n  handoff:')
  )
  const handoff = native.slice(native.indexOf('  handoff:'))
  assert.doesNotMatch(checks, /^ {4}needs:/m)
  assert.doesNotMatch(prepare, /^ {4}needs:/m)
  assert.match(builds, /^ {4}needs: prepare$/m)
  assert.match(handoff, /^ {4}needs: \[static-checks, native\]$/m)
  for (const command of [
    `"$RUNNER_TEMP/tools/bin/actionlint" -shellcheck='shellcheck -S warning' examples/container-publishing/release.yml`,
    '.github/actions/deploy-core/tests/check-action-pins.sh examples/container-publishing/release.yml',
    '"$RUNNER_TEMP/tools/bin/zizmor" --offline examples/container-publishing/release.yml',
    'shellcheck -e SC1091 scripts/*axum_container*.sh examples/container-publishing/publish.sh',
  ]) {
    assert.ok(checks.includes(command), `static-checks must own ${command}`)
    assert.equal(
      native.split(command).length - 1,
      1,
      'static checks must run once'
    )
    assert.ok(
      !prepare.includes(command),
      'static checks must not block preparation'
    )
  }
  for (const pin of [
    'ACTIONLINT_VERSION: 1.7.7',
    'YQ_VERSION: 4.53.3',
    'ZIZMOR_VERSION: 1.16.3',
  ]) {
    assert.ok(native.includes(pin), `validator pin must remain ${pin}`)
  }
  assert.match(
    checks,
    /INSTALL_DIR="\$bin" scripts\/install-actionlint\.sh "\$ACTIONLINT_VERSION"/
  )
  assert.match(
    checks,
    /INSTALL_DIR="\$bin" scripts\/install-yq\.sh "\$YQ_VERSION"/
  )
  assert.match(
    checks,
    /cargo install zizmor --version "\$ZIZMOR_VERSION" --locked/
  )
})
