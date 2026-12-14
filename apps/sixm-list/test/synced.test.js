// Memory first, the database as a rare copy: lib/store.js createSyncedStore.

import assert from "node:assert/strict";
import { test } from "node:test";

import { SYNC_EVERY_MS, SYNC_PAUSE_MS, createSyncedStore } from "../lib/store.js";

/** A database with hashes only, counting its commands. */
function database() {
  const hash = new Map();
  const db = { hash, commands: 0, broken: false, calls: 0 };
  db.fetchImpl = async (_url, { body }) => {
    db.calls++;
    const out = JSON.parse(body).map(([name, , ...rest]) => {
      db.commands++;
      if (db.broken) return { error: "ERR max requests limit exceeded. Limit: 500000, Usage: 500001." };
      if (name === "HSET") for (let i = 0; i < rest.length; i += 2) hash.set(rest[i], rest[i + 1]);
      else if (name === "HDEL") for (const k of rest) hash.delete(k);
      else if (name === "HGETALL") return { result: [...hash].flat() };
      else return { error: `unknown ${name}` };
      return { result: 1 };
    });
    return Response.json(out);
  };
  return db;
}

const at = { ms: 1_000_000 };
const make = (db) => createSyncedStore({ url: "https://db.test", token: "t", fetchImpl: db.fetchImpl, now: () => at.ms });
const beat = (store, key, opts = {}) => {
  const time = Math.floor(at.ms / 1000);
  return store.put(key, { key, time, seen: time, players: [] }, 180, { ownerIp: "192.0.2.1", beatTime: time, nowSec: time, ...opts });
};
const names = async (store) => (await store.all()).map((s) => s.key).sort();

test("a used-up database doesn't take the list down, and is left alone", async (t) => {
  const said = t.mock.method(console, "error", () => {});
  const db = database();
  db.broken = true;
  const store = make(db);
  assert.deepEqual(await names(store), []);
  assert.equal((await beat(store, "a")).ok, true);
  for (let i = 0; i < 50; i++) assert.deepEqual(await names(store), ["a"]);
  assert.equal(db.calls, 1);
  // It recovers by itself, with what was listed meanwhile.
  db.broken = false;
  at.ms += SYNC_PAUSE_MS + 1;
  await beat(store, "a");
  await names(store);
  assert.deepEqual([...db.hash.keys()], ["a"]);
  assert.equal(said.mock.callCount(), 1);
});

test("requests don't each cost a command", async () => {
  const db = database();
  const store = make(db);
  for (let i = 0; i < 20; i++) {
    await beat(store, `s${i}`);
    for (let k = 0; k < 20; k++) await store.all();
    await store.get(`s${i}`);
    await store.takeToken("list", "192.0.2.9", 60, 20);
  }
  assert.ok(db.commands <= 3, `${db.commands} commands`);
  at.ms += SYNC_EVERY_MS + 1;
  await store.all();
  assert.equal(db.hash.size, 20);
});

test("a new instance starts with the list, and two agree within a minute", async () => {
  const db = database();
  const one = make(db);
  await beat(one, "a");
  await one.all();
  const two = make(db);
  assert.deepEqual(await names(two), ["a"]);
  at.ms += 5_000;
  await beat(two, "b");
  at.ms += SYNC_EVERY_MS + 1;
  await two.all();
  assert.deepEqual(await names(one), ["a", "b"]);
});

test("a server that said goodbye isn't brought back by the copy", async () => {
  const db = database();
  const one = make(db);
  await beat(one, "a");
  await one.all();
  at.ms += 10_000;
  assert.equal((await one.remove("a", { beatTime: Math.floor(at.ms / 1000) })).ok, true);
  assert.deepEqual(await names(one), []);
  at.ms += SYNC_EVERY_MS + 1;
  assert.deepEqual(await names(one), []);
  assert.equal(db.hash.size, 0);
  // And it can come back.
  await beat(one, "a");
  assert.deepEqual(await names(one), ["a"]);
});

test("listings run out, also in the database", async () => {
  const db = database();
  const store = make(db);
  await beat(store, "a");
  await store.all();
  at.ms += 181_000;
  assert.deepEqual(await names(store), []);
  for (let i = 0; i < 5; i++) {
    at.ms += SYNC_EVERY_MS + 1;
    await store.all();
  }
  assert.equal(db.hash.size, 0);
});

test("an unreadable or foreign record is skipped", async () => {
  const db = database();
  db.hash.set("x", "{");
  db.hash.set("y", JSON.stringify({ value: { key: "z", time: 5 }, owner: "", until: at.ms + 60_000 }));
  assert.deepEqual(await names(make(db)), []);
});
