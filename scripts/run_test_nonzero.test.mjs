import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";

const script = fileURLToPath(new URL("./run_test_nonzero.sh", import.meta.url));

const summary = (passed) =>
  `test result: ok. ${passed} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n`;
const passedOutput = (names) =>
  names.map((name) => `test ${name} ... ok\n`).join("") + summary(names.length);

const fastlyBodylessSentinel =
  "outbound::fastly_impl::tests::native_bodyless_disposition_precedes_caps_and_sdk_reads";
// Exact interrupted test record from run 41004602092, job 123896528448.
const viceroyDiagnostic =
  "2026-10-30T04:54:37.540446Z ERROR Backend connection error for 'ez_b31v1_b9a7c76e3ec6916758e259f8dc3e932c30f858c644a3c8cef480baa258e2606b' (http://127.0.0.1:9/): error trying to connect: tcp connect error: Connection refused (os error 111)";
// Viceroy 0.23.0 records the same error as a structured field with its source chain.
const structuredViceroyDiagnostic =
  "2026-12-10T07:23:29.794789Z ERROR error=Backend connection error for 'ez_b31v2_7cefadba27333d076560e624fd26c21faad3cdcf660d7284c1bb8295bacef323' (http://127.0.0.1:62000/) error.sources=[client error (Connect), tcp connect error, Connection refused (os error 61)]";
const splitViceroyPass = (name) =>
  `test ${name} ... ${viceroyDiagnostic}\nok\n`;
// A completed pass and a following host diagnostic share a line in run 41777623478.
const suffixedViceroyPass = (name) =>
  `test ${name} ... ok${viceroyDiagnostic}\n`;
// Both interruptions occur together in run 41802050941, job 126479930228.
const splitSuffixedViceroyPass = (name) =>
  `test ${name} ... ${viceroyDiagnostic}\n${viceroyDiagnostic}\nok${viceroyDiagnostic}\n`;

function inventoryCommand(environment) {
  return inventory.cases.find(
    (c) =>
      environment.split(",").includes(c.environment) &&
      c.implementation === "ready" &&
      c.command.includes(" cargo test "),
  )?.command;
}

function run(
  mode,
  listed = ["tests::sentinel"],
  exit = 0,
  required = ["sentinel"],
  {
    output = passedOutput(listed),
    stderr = "",
    listExit = 0,
    env = process.env,
  } = {},
) {
  const inventoryMode = required[0] === "--inventory";
  const cargoArgs = inventoryMode
    ? (inventoryCommand(required[1])?.split(" cargo ")[1].split(" ") ?? [
        "test",
      ])
    : [];
  const fixture = `
    const mode = ${JSON.stringify(mode)};
    const prefix = ${JSON.stringify(cargoArgs)};
    const supplied = process.argv.slice(${inventoryMode ? 2 : 1});
    if (JSON.stringify(supplied.slice(0, prefix.length)) !== JSON.stringify(prefix)) process.exit(86);
    const args = supplied.slice(prefix.length);
    if (${inventoryMode} && args[0] === "--") args.shift();
    const listing = args.includes("--list");
    const expected = [...(mode ? [mode] : []), ...(listing ? ["--list"] : [])];
    if (JSON.stringify(args) !== JSON.stringify(expected)) process.exit(87);
    if (listing) {
      for (const name of ${JSON.stringify(listed)}) console.log(name + ": test");
      process.exitCode = ${listExit};
    } else {
      console.log("executed");
      process.stdout.write(${JSON.stringify(output)});
      process.stderr.write(${JSON.stringify(stderr)});
      process.exitCode = ${exit};
    }
  `;
  const directory = inventoryMode
    ? mkdtempSync(join(tmpdir(), "edgezero-guard-cargo-"))
    : null;
  try {
    if (directory) {
      writeFileSync(
        join(directory, "cargo"),
        `#!${process.execPath}\n${fixture}`,
        {
          mode: 0o700,
        },
      );
    }
    return spawnSync(
      "bash",
      [
        script,
        ...(mode ? [mode] : []),
        ...required,
        ...(inventoryMode
          ? ["cargo", ...cargoArgs]
          : [process.execPath, "-e", fixture]),
      ],
      {
        encoding: "utf8",
        env: directory ? { ...env, PATH: `${directory}:${env.PATH}` } : env,
      },
    );
  } finally {
    if (directory) rmSync(directory, { recursive: true, force: true });
  }
}

for (const mode of [null, "--ignored", "--include-ignored"]) {
  test(`guard forwards ${mode ?? "default"} selection to listing and execution`, () => {
    const result = run(mode);
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /executed/);
  });

  test(`guard preserves ${mode ?? "default"} execution failure`, () => {
    assert.equal(run(mode, ["tests::sentinel"], 42).status, 42);
  });
}

test("guard rejects zero or missing sentinel tests before execution", () => {
  for (const listed of [[], ["tests::sentinel_suffix"]]) {
    const result = run(null, listed);
    assert.equal(result.status, 1, result.stderr);
    assert.doesNotMatch(result.stdout, /executed/);
  }
});

test("guard rejects empty sentinel names rather than accepting an unnamed summary", () => {
  for (const sentinel of ["", " ", "\nsentinel", "sentinel\n\nother"]) {
    const result = run(null, ["tests::sentinel"], 0, [sentinel], {
      output: summary(1),
    });
    assert.equal(result.status, 2, result.stderr);
    assert.doesNotMatch(result.stdout, /executed/);
  }
});

test("shared dependency helper explicitly invokes the Bash guard", () => {
  const helper = readFileSync(
    new URL("./check_shared_dep_pins.sh", import.meta.url),
    "utf8",
  );
  assert.match(helper, /^\s*bash scripts\/run_test_nonzero\.sh /m);
  assert.doesNotMatch(helper, /^\s*sh scripts\/run_test_nonzero\.sh /m);
});

test("guard preserves listing failure without executing", () => {
  const result = run(null, ["tests::sentinel"], 0, ["sentinel"], {
    listExit: 128,
  });
  assert.equal(result.status, 128, result.stderr);
  assert.doesNotMatch(result.stdout, /executed/);
});

for (const [name, output] of [
  ["empty execution", ""],
  ["zero passed tests", summary(0)],
  ["only ignored tests", "test tests::sentinel ... ignored\n" + summary(0)],
  ["a named pass without a summary", "test tests::sentinel ... ok\n"],
  [
    "a failed summary",
    "test tests::sentinel ... ok\ntest result: FAILED. 1 passed; 1 failed; 0 ignored;\n",
  ],
  [
    "a failed binary after a passing binary",
    passedOutput(["tests::sentinel"]) +
      "test result: FAILED. 0 passed; 1 failed; 0 ignored;\n",
  ],
  [
    "a success summary with failed tests",
    "test tests::sentinel ... ok\ntest result: ok. 1 passed; 1 failed; 0 ignored;\n",
  ],
  ["an unnamed positive summary", summary(1)],
  ["quiet output", "running 1 test\n.\n" + summary(1)],
  ["terse output without names", "running 2 tests\n..\n" + summary(2)],
  ["an unrelated pass", passedOutput(["tests::unrelated"])],
  ["a suffixed name", passedOutput(["tests::sentinel_suffix"])],
  ["a prefixed name", passedOutput(["tests::not_sentinel"])],
  [
    "an ignored sentinel",
    "test tests::sentinel ... ignored\n" + passedOutput(["tests::unrelated"]),
  ],
  [
    "a failed sentinel",
    "test tests::sentinel ... FAILED\n" + passedOutput(["tests::unrelated"]),
  ],
  ["a listed but not passed sentinel", "tests::sentinel: test\n" + summary(1)],
  [
    "a passed sentinel without a name boundary",
    "test not_tests::sentinel_extra ... ok\n" + summary(1),
  ],
]) {
  test(`guard rejects ${name} despite a successful exit`, () => {
    const result = run(null, ["tests::sentinel"], 0, ["sentinel"], { output });
    assert.equal(
      result.status,
      1,
      `${name}: ${result.stdout}\n${result.stderr}`,
    );
    assert.match(result.stdout, /executed/);
  });
}

for (const mode of [null, "--ignored", "--include-ignored"]) {
  test(`guard rejects ${mode ?? "default"} zero execution after a nonempty listing`, () => {
    const result = run(mode, ["tests::sentinel"], 0, ["sentinel"], {
      output: summary(0),
    });
    assert.equal(result.status, 1, result.stderr);
  });
}

test("guard preserves execution failure even without a summary", () => {
  const result = run(null, ["tests::sentinel"], 43, ["sentinel"], {
    output: "",
  });
  assert.equal(result.status, 43, result.stderr);
});

test("guard accepts default WASM named output without measured counts or format flags", () => {
  const output =
    "running 1 test\ntest tests::sentinel ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 filtered out; finished in 0.01s\n";
  const result = run(null, ["tests::sentinel"], 0, ["sentinel"], { output });
  assert.equal(result.status, 0, result.stderr);
});

test("guard accepts zero-test binaries around a passing binary", () => {
  const output = summary(0) + passedOutput(["tests::sentinel"]) + summary(0);
  const result = run(null, ["tests::sentinel"], 0, ["sentinel"], { output });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stdout.match(/executed/g)?.length, 1);
});

test("guard accepts named results and summaries written to stderr", () => {
  const result = run(null, ["tests::sentinel"], 0, ["sentinel"], {
    output: "",
    stderr: passedOutput(["tests::sentinel"]),
  });
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /test tests::sentinel \.\.\. ok/);
});

for (const [name, output] of [
  [
    "a completed pass immediately followed by a Viceroy diagnostic",
    suffixedViceroyPass(fastlyBodylessSentinel) + summary(1),
  ],
  [
    "a split pass whose completion also has a Viceroy diagnostic suffix",
    splitSuffixedViceroyPass(fastlyBodylessSentinel) + summary(1),
  ],
  [
    "a colored split should-panic completion with a Viceroy diagnostic suffix",
    splitSuffixedViceroyPass(fastlyBodylessSentinel)
      .replace(" ... ", " - should panic ... ")
      .replace("\nok", "\n\u001b[32mok\u001b[0m")
      .replaceAll("\n", "\r\n") + summary(1),
  ],
  [
    "a colored should-panic pass followed by a Viceroy diagnostic and CRLF",
    `test ${fastlyBodylessSentinel} - should panic ... \u001b[32mok\u001b[0m${viceroyDiagnostic}\r\n` +
      summary(1),
  ],
  [
    "the actual split Viceroy CI record",
    splitViceroyPass(fastlyBodylessSentinel) +
      "test result: ok. 280 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.58s\n",
  ],
  [
    "colored Viceroy diagnostics and completion",
    `test ${fastlyBodylessSentinel} ... ${viceroyDiagnostic
      .replace(
        "2026-10-30T04:54:37.540446Z",
        "\u001b[2m2026-10-30T04:54:37.540446Z\u001b[0m",
      )
      .replace("ERROR", "\u001b[31mERROR\u001b[0m")}\n\u001b[32mok\u001b[0m\n` +
      summary(1),
  ],
  [
    "multiple timestamped Viceroy host lines",
    `test ${fastlyBodylessSentinel} ... ${viceroyDiagnostic}\n${viceroyDiagnostic}\nok\n` +
      summary(1),
  ],
  [
    "a Viceroy diagnostic on its own line after the test prefix",
    `test ${fastlyBodylessSentinel} ... \n${viceroyDiagnostic}\nok\n` +
      summary(1),
  ],
  [
    "split and suffixed Viceroy 0.23.0 structured diagnostics",
    `test ${fastlyBodylessSentinel} ... ${structuredViceroyDiagnostic}\n${structuredViceroyDiagnostic}\nok${structuredViceroyDiagnostic}\n` +
      summary(1),
  ],
  [
    "an interrupted should-panic pass",
    `test ${fastlyBodylessSentinel} - should panic ... ${viceroyDiagnostic}\nok\n` +
      summary(1),
  ],
]) {
  test(`guard accepts ${name}`, () => {
    const result = run(
      null,
      [fastlyBodylessSentinel],
      0,
      [fastlyBodylessSentinel],
      {
        output,
      },
    );
    assert.equal(result.status, 0, result.stderr);
  });
}

const interruptedSentinel = `test tests::sentinel ... ${viceroyDiagnostic}\n`;
for (const [name, output] of [
  ...[
    ["okay instead of ok", `okay${viceroyDiagnostic}`],
    ["extra text after ok", `ok extra${viceroyDiagnostic}`],
    ["a missing timestamp", `ok${viceroyDiagnostic.split("Z ")[1]}`],
    ["a malformed timestamp", `ok${viceroyDiagnostic.replace("2026-", "26-")}`],
    [
      "an unrelated diagnostic",
      `ok${viceroyDiagnostic.replace("Backend connection error for", "unrelated log for")}`,
    ],
    ["a failed status", `FAILED${viceroyDiagnostic}`],
    ["an ignored status", `ignored${viceroyDiagnostic}`],
  ].flatMap(([name, detail]) => [
    [
      `a diagnostic-suffixed pass with ${name}`,
      `test tests::sentinel ... ${detail}\n${summary(1)}`,
    ],
    [
      `a split diagnostic-suffixed pass with ${name}`,
      `${interruptedSentinel}${detail}\n${summary(1)}`,
    ],
  ]),
  ...[
    ["no summary", ""],
    ["a zero-test summary", summary(0)],
    ["a failed summary", "test result: FAILED. 1 passed; 1 failed;\n"],
  ].map(([name, ending]) => [
    `a split diagnostic-suffixed pass with ${name}`,
    splitSuffixedViceroyPass("tests::sentinel") + ending,
  ]),
  [
    "a diagnostic-suffixed pass without a summary",
    suffixedViceroyPass("tests::sentinel"),
  ],
  [
    "a diagnostic-suffixed pass with zero passed tests",
    suffixedViceroyPass("tests::sentinel") + summary(0),
  ],
  [
    "a diagnostic-suffixed pass with a failed summary",
    suffixedViceroyPass("tests::sentinel") +
      "test result: FAILED. 1 passed; 1 failed;\n",
  ],
  [
    "a wrong split test name",
    splitViceroyPass("tests::unrelated") + summary(1),
  ],
  [
    "a suffixed split name",
    splitViceroyPass("tests::sentinel_suffix") + summary(1),
  ],
  [
    "a prefixed split name",
    splitViceroyPass("tests::not_sentinel") + summary(1),
  ],
  ["a failed split test", interruptedSentinel + "FAILED\nok\n" + summary(1)],
  ["an ignored split test", interruptedSentinel + "ignored\nok\n" + summary(1)],
  ["a split test without ok", interruptedSentinel + summary(1)],
  ["a split test without a summary", interruptedSentinel + "ok\n"],
  [
    "a split test with zero passed tests",
    interruptedSentinel + "ok\n" + summary(0),
  ],
  [
    "a split test with a failed summary",
    interruptedSentinel + "ok\ntest result: FAILED. 1 passed; 1 failed;\n",
  ],
  [
    "a split test with failed tests in a success summary",
    interruptedSentinel + "ok\ntest result: ok. 1 passed; 1 failed;\n",
  ],
  [
    "a pending record reset by another test start",
    interruptedSentinel + "test tests::unrelated ... \nok\n" + summary(1),
  ],
  [
    "a pending record reset by another test pass",
    interruptedSentinel + "test tests::unrelated ... ok\nok\n" + summary(1),
  ],
  [
    "a pending record reset by a summary",
    interruptedSentinel + summary(1) + "ok\n",
  ],
  [
    "a pending record reset by an unrecognized log",
    interruptedSentinel + "unrecognized log\nok\n" + summary(1),
  ],
  [
    "a pending record reset by a timestamped non-host log",
    interruptedSentinel +
      "2026-10-30T04:54:37.540446Z ERROR unrelated log\nok\n" +
      summary(1),
  ],
  [
    "a pending record reset by a blank line",
    interruptedSentinel + "\nok\n" + summary(1),
  ],
  [
    "an unrecognized inline interruption followed by a host log",
    `test tests::sentinel ... unrelated log\n${viceroyDiagnostic}\nok\n` +
      summary(1),
  ],
  [
    "a host interruption without its timestamp",
    `test tests::sentinel ... ${viceroyDiagnostic.split("Z ")[1]}\nok\n` +
      summary(1),
  ],
  [
    "a forged multiline pass without a host diagnostic",
    "test tests::sentinel ... \nok\n" + summary(1),
  ],
  [
    "a host diagnostic without a test record",
    `${viceroyDiagnostic}\nok\n` + summary(1),
  ],
  ["a non-standalone ok", interruptedSentinel + "ok extra\n" + summary(1)],
  ["an indented ok", interruptedSentinel + " ok\n" + summary(1)],
  ["a summary and standalone ok only", summary(1) + "ok\n"],
]) {
  test(`guard rejects ${name}`, () => {
    const result = run(null, ["tests::sentinel"], 0, ["sentinel"], { output });
    assert.equal(result.status, 1, `${result.stdout}\n${result.stderr}`);
  });
}

test("a diagnostic-suffixed pass preserves command failure", () => {
  for (const pass of [suffixedViceroyPass, splitSuffixedViceroyPass]) {
    const result = run(null, ["tests::sentinel"], 42, ["sentinel"], {
      output: pass("tests::sentinel") + summary(1),
    });
    assert.equal(result.status, 42, result.stderr);
  }
});

test("a split suffixed completion requires an uninterrupted pending test association", () => {
  for (const prefix of [
    `${viceroyDiagnostic}\n`,
    "test tests::sentinel ... \n",
    interruptedSentinel + "FAILED\n",
    interruptedSentinel + "ignored\n",
    interruptedSentinel + "\n",
    interruptedSentinel + "unrecognized log\n",
    interruptedSentinel + "test tests::unrelated ... \n",
    interruptedSentinel + "test tests::unrelated ... ok\n",
    interruptedSentinel + summary(1),
    `test tests::sentinel ... unrelated log\n${viceroyDiagnostic}\n`,
  ]) {
    const result = run(null, ["tests::sentinel"], 0, ["sentinel"], {
      output: prefix + `ok${viceroyDiagnostic}\n` + summary(1),
    });
    assert.equal(result.status, 1, `${prefix}: ${result.stderr}`);
  }
});

test("split passes preserve literal suffix boundaries and require every sentinel", () => {
  const listed = ["tests::sentinel[0]", "tests::second"];
  const required = ["sentinel[0]\nsecond"];
  const output = listed.map(splitViceroyPass).join("") + summary(2);
  assert.equal(run(null, listed, 0, required, { output }).status, 0);
  for (const name of listed) {
    const result = run(null, listed, 0, required, {
      output: splitViceroyPass(name) + summary(1),
    });
    assert.equal(result.status, 1, result.stderr);
  }
});

test("guard requires every newline-separated sentinel to pass", () => {
  const listed = ["tests::sentinel", "tests::second"];
  const required = ["sentinel\nsecond"];
  assert.equal(run(null, listed, 0, required).status, 0);
  for (const name of listed) {
    const result = run(null, listed, 0, required, {
      output: passedOutput(listed.filter((test) => test !== name)),
    });
    assert.equal(result.status, 1, result.stderr);
    assert.ok(
      result.stderr.includes(
        `required sentinel test not passed: ${name.split("::").at(-1)}`,
      ),
    );
  }
});

test("guard matches explicit sentinel suffixes literally, not as regular expressions", () => {
  assert.equal(run(null, ["tests::sentinel[0]"], 0, ["sentinel[0]"]).status, 0);
  const listed = run(null, ["tests::sentinel_extra"], 0, ["sentinel.*"]);
  assert.equal(listed.status, 1, listed.stderr);
  assert.doesNotMatch(listed.stdout, /executed/);
  const executed = run(null, ["tests::sentinel.*"], 0, ["sentinel.*"], {
    output: passedOutput(["tests::sentinel_extra"]),
  });
  assert.equal(executed.status, 1, executed.stderr);
});

test("guard preserves command and tee failures independently", (t) => {
  const directory = mkdtempSync(join(tmpdir(), "edgezero-tee-test-"));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  writeFileSync(
    join(directory, "tee"),
    "#!/usr/bin/env bash\ncat >/dev/null\nexit 73\n",
    { mode: 0o755 },
  );
  const options = {
    env: { ...process.env, PATH: `${directory}:${process.env.PATH}` },
  };
  assert.equal(
    run(null, ["tests::sentinel"], 0, ["sentinel"], options).status,
    73,
  );
  assert.equal(
    run(null, ["tests::sentinel"], 42, ["sentinel"], options).status,
    42,
  );
});

test(
  "guard streams stdout and stderr before execution finishes",
  { timeout: 10000 },
  async (t) => {
    const directory = mkdtempSync(join(tmpdir(), "edgezero-stream-test-"));
    t.after(() => rmSync(directory, { recursive: true, force: true }));
    const acknowledgement = join(directory, "streamed");
    const fixture = `
    if (process.argv.includes("--list")) {
      console.log("tests::sentinel: test");
    } else {
      console.log("streamed stdout");
      console.error("streamed stderr");
      const poll = setInterval(() => {
        if (require("node:fs").existsSync(${JSON.stringify(acknowledgement)})) {
          clearInterval(poll);
          console.log(${JSON.stringify(passedOutput(["tests::sentinel"]))});
        }
      }, 10);
      setTimeout(() => process.exit(88), 3000).unref();
    }
  `;
    const child = spawn("bash", [
      script,
      "sentinel",
      process.execPath,
      "-e",
      fixture,
    ]);
    t.after(() => child.kill());
    let output = "";
    let streamed = false;
    child.stdout.on("data", (chunk) => {
      output += chunk;
      if (
        output.includes("streamed stdout") &&
        output.includes("streamed stderr")
      ) {
        streamed = true;
        writeFileSync(acknowledgement, "observed");
      }
    });
    let stderr = "";
    child.stderr.on("data", (chunk) => {
      stderr += chunk;
    });
    const status = await new Promise((resolve, reject) => {
      child.once("error", reject);
      child.once("close", resolve);
    });
    assert.equal(status, 0, stderr);
    assert.equal(streamed, true);
  },
);

const inventory = JSON.parse(
  readFileSync(
    new URL(
      "../crates/edgezero-test-harness/acceptance/outbound-cutover-cases.json",
      import.meta.url,
    ),
    "utf8",
  ),
);

test("inventory selection requires the prebuilt harness before starting Cargo", () => {
  const result = run(null, [], 0, ["--inventory", "unit/core"], {
    env: { ...process.env, EDGEZERO_TEST_HARNESS_BIN: "" },
  });
  assert.equal(result.status, 2, result.stderr);
  assert.match(
    result.stderr,
    /requires an executable EDGEZERO_TEST_HARNESS_BIN/,
  );
  assert.doesNotMatch(result.stdout, /executed/);
  const guard = readFileSync(script, "utf8");
  assert.match(guard, /"\$EDGEZERO_TEST_HARNESS_BIN" acceptance --sentinels/);
  assert.doesNotMatch(
    guard,
    /check_outbound_cutover_evidence|test_integration\.sh|cargo run/,
  );
});
for (const [environment, mode] of [
  ["axum/native-tcp,unit/axum,axum/http1,axum", null],
  ["axum/http1-chunked", "--include-ignored"],
  ["unit/core", null],
  ["unit/cloudflare", null],
  ["unit/fastly", null],
]) {
  const required = inventory.cases
    .filter(
      (c) =>
        environment.split(",").includes(c.environment) &&
        c.implementation === "ready" &&
        c.command === inventoryCommand(environment),
    )
    .flatMap((c) => [c.sentinel, ...(c.additional_sentinels ?? [])]);
  assert.ok(required.length > 0, `${environment} must have required sentinels`);

  test(`${environment} inventory guard executes the whole suite once`, () => {
    const result = run(mode, [...required, "unrelated::test"], 0, [
      "--inventory",
      environment,
    ]);
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout.match(/executed/g)?.length, 1);
  });

  test(`${environment} inventory guard rejects every missing required test`, () => {
    for (const name of required) {
      const result = run(
        mode,
        required.filter((test) => test !== name),
        0,
        ["--inventory", environment],
      );
      assert.equal(result.status, 1, `${name}: ${result.stderr}`);
      assert.match(result.stderr, /required sentinel test not listed/);
      assert.doesNotMatch(result.stdout, /executed/);
    }
  });

  test(`${environment} inventory guard preserves suite failure`, () => {
    assert.equal(
      run(mode, required, 42, ["--inventory", environment]).status,
      42,
    );
  });

  test(`${environment} inventory guard requires exact passed sentinel names`, () => {
    const name = required.at(-1);
    for (const replacement of [null, `other::${name}`, `${name}_suffix`]) {
      const passed = required.filter((test) => test !== name);
      if (replacement) passed.push(replacement);
      const result = run(mode, required, 0, ["--inventory", environment], {
        output: passedOutput(passed),
      });
      assert.equal(result.status, 1, `${name}: ${result.stderr}`);
      assert.match(result.stderr, /required sentinel test not passed/);
    }
  });

  for (const [shape, pass] of [
    ["split", splitViceroyPass],
    ["suffix", suffixedViceroyPass],
    ["split with suffix", splitSuffixedViceroyPass],
  ]) {
    test(`${environment} inventory guard requires exact ${shape} sentinel names`, () => {
      const name = required.at(-1);
      for (const replacement of [name, `other::${name}`, `${name}_suffix`]) {
        const output =
          required
            .filter((sentinel) => sentinel !== name)
            .map((sentinel) => `test ${sentinel} ... ok\n`)
            .join("") +
          pass(replacement) +
          summary(required.length);
        const result = run(mode, required, 0, ["--inventory", environment], {
          output,
        });
        assert.equal(
          result.status,
          replacement === name ? 0 : 1,
          result.stderr,
        );
      }
    });
  }

  test(`${environment} inventory guard rejects nonexact listed sentinel names`, () => {
    const listed = required.map((name) => `other::${name}`);
    const result = run(mode, listed, 0, ["--inventory", environment]);
    assert.equal(result.status, 1, result.stderr);
    assert.doesNotMatch(result.stdout, /executed/);
  });
}

test("inventory guard rejects unknown environments", () => {
  const unknown = run(null, [], 0, ["--inventory", "unknown"]);
  assert.equal(unknown.status, 1, unknown.stderr);
  assert.match(unknown.stderr, /no ready test sentinels/);
  assert.doesNotMatch(unknown.stdout, /executed/);
});
