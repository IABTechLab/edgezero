import Worker, { EdgeZeroRecordShard } from "./build/worker/shim.mjs";
export { EdgeZeroRecordShard };

// Only the fixture namespaces can inject faults. The contract and races go
// through EdgeZero's ordinary Worker entry point and the unwrapped shard.
export default class extends Worker {
  fetch(request) {
    if (new URL(request.url).pathname.startsWith("/sweep/")) {
      const namespace = this.env.FAULTS;
      return namespace.get(namespace.idFromName("sweep")).fetch(request);
    }
    return super.fetch(request);
  }
}

export class ForeignShard {
  fetch(request) {
    const path = new URL(request.url).pathname;
    return new Response(null, {
      status: ["/v1/insert", "/v1/delete"].includes(path) ? 204 : 404,
    });
  }
}

export class FaultShard {
  constructor(state, env) {
    this.storage = state.storage;
    this.env = env;
    this.delegate = new EdgeZeroRecordShard(
      {
        storage: {
          sql: state.storage.sql,
          transaction: (callback) =>
            state.storage.transaction(async (txn) => {
              const result = await callback({
                getAlarm: () => txn.getAlarm(),
                setAlarm: async (ts) => {
                  await txn.setAlarm(ts);
                  if (this.failAlarm) throw new Error("alarm failure");
                },
              });
              if (this.failCommit)
                throw new Error("post-callback commit failure");
              return result;
            }),
        },
      },
      env,
    );
  }

  async fetch(req) {
    const path = new URL(req.url).pathname;
    if (path.startsWith("/sweep/")) return this.sweepProbe(path);
    const header = req.headers.get("x-ez-write-meta");
    const key =
      header &&
      JSON.parse(atob(header.replaceAll("-", "+").replaceAll("_", "/"))).key;
    const { sql } = this.storage;
    this.failCommit = key === "fault/commit";
    this.failAlarm = key === "fault/alarm" && !this.alarmFailed;
    if (this.failAlarm) this.alarmFailed = true;
    if (key === "fault/new-instance")
      sql.exec("UPDATE edgezero_meta SET instance = 'changed'");
    if (key === "fault/precision")
      sql.exec("UPDATE edgezero_meta SET allocator = '9007199254740992'");
    if (key === "fault/max")
      sql.exec("UPDATE edgezero_meta SET allocator = '18446744073709551615'");
    // Simulate a lost wake-up on a warm shard. A conflicting Add must repair it.
    if (key === "fault/alarm" && !this.failAlarm)
      await this.storage.deleteAlarm();
    const result = await this.delegate.fetch(req);
    if (key === "fault/alarm") {
      const alarm = await this.storage.getAlarm();
      if (this.failAlarm ? alarm !== null : alarm === null)
        throw new Error("wrong alarm state");
    }
    if (path === "/v1/lookup" && !this.started) {
      this.started = true;
      if (
        sql
          .exec("SELECT name FROM sqlite_master WHERE name LIKE 'edgezero_%'")
          .toArray().length
      )
        throw new Error("lookup created tables");
    }
    return result;
  }

  async sweepProbe(path) {
    const { sql } = this.storage;
    const rpc = (op, body, headers) =>
      this.delegate.fetch(
        new Request("https://fixture/v1/" + op, {
          method: "POST",
          body: JSON.stringify(body),
          headers,
        }),
      );
    const add = (key) =>
      rpc("insert", "live", {
        "x-ez-write-meta": btoa(JSON.stringify({ key, mode: "add" })).replace(
          /=+$/,
          "",
        ),
      });
    if (path === "/sweep/seed") {
      if ((await add("group/live")).status !== 204)
        throw new Error("seed failed");
      // Simulate a shard reactivating after all alarm retries were exhausted.
      sql.exec(`WITH RECURSIVE ids(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM ids WHERE i<513)
        INSERT INTO edgezero_rows(key,body,generation,expires_at_ms)
        SELECT 'group/'||i, X'01', '1', 1 FROM ids`);
      const expired = { key: "group/1" };
      if (
        (await rpc("lookup", expired)).status !== 404 ||
        (await rpc("exists-strong", expired)).status !== 200
      ) {
        throw new Error("expected logical miss but physical presence");
      }
      const page = await rpc("list", { prefix: "group/", limit: 10 });
      if ((await page.json()).keys.join() !== "group/live")
        throw new Error("listed expired row");

      // A fresh instance must recover with only a read, not another TTL write.
      this.delegate = new EdgeZeroRecordShard(
        { storage: this.storage },
        this.env,
      );
      await rpc("lookup", expired);
    } else if (path === "/sweep/recreate") {
      if ((await add("group/1")).status !== 204)
        throw new Error("expired key still blocked");
      return rpc("lookup", { key: "group/1" });
    }
    return Response.json(
      sql
        .exec(
          "SELECT count(*) AS remaining, max(key) AS last FROM edgezero_rows",
        )
        .one(),
    );
  }

  alarm() {
    return this.delegate.alarm();
  }
}
