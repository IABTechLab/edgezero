import assert from "node:assert/strict";
import { realpathSync } from "node:fs";
import { createRequire } from "node:module";
import { setTimeout as delay } from "node:timers/promises";
import test from "node:test";

const { unstable_dev } = createRequire(realpathSync(process.argv[2]))(
  "wrangler",
);

test("SQLite Durable Object record store", async (t) => {
  const worker = await unstable_dev("records.mjs", {
    config: "wrangler.records.toml",
    local: true,
    persist: false,
    port: 0,
    experimental: { disableExperimentalWarning: true, watch: false },
  });
  t.after(() => worker.stop());

  async function request(path, options) {
    const res = await worker.fetch(path, options);
    const body = await res.text();
    assert.equal(res.status, 200, path + ": " + body);
    return body;
  }

  assert.equal(await request("/records/manual"), "manual-ok");
  assert.equal(await request("/records/contract"), "contract-ok");
  assert.equal(await request("/records/faults"), "faults-ok");
  for (const path of ["/records/undeclared", "/records/undeclared-retained"]) {
    const res = await worker.fetch(path);
    assert.equal(
      res.status,
      500,
      path + ": undeclared record ID must fail assembly",
    );
    await res.text();
  }

  async function race(headers) {
    const results = await Promise.all(
      Array.from({ length: 8 }, () =>
        request("/records/race", { method: "POST", headers }),
      ),
    );
    assert.equal(results.filter((r) => r === "Written").length, 1);
    assert.equal(results.filter((r) => r === "PreconditionFailed").length, 7);
  }
  await race({});
  const generation = await request("/records/generation");
  await race({ "x-gen": generation });
  assert.notEqual(await request("/records/generation"), generation);

  // More than two batches must drain without a minute of cooldown per batch.
  await request("/sweep/seed");
  const deadline = Date.now() + 15_000;
  let rows;
  do {
    await delay(100);
    rows = JSON.parse(await request("/sweep/count"));
  } while (rows.remaining > 1 && Date.now() < deadline);
  assert.deepEqual(rows, { remaining: 1, last: "group/live" });
  const recreated = await worker.fetch("/sweep/recreate");
  assert.equal(recreated.status, 200);
  assert.equal(recreated.headers.get("x-ez-gen"), "2");
  await recreated.text();
});
