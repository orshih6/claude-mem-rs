// Stores 200 observations in claude-mem's database with claude-mem's own
// SessionStore, so its context hook has as much to read as cmr's has after
// 200 tool events with the `none` provider. claude-mem stores nothing
// without a model, so without this seed its hooks would read an empty
// database. Run by bench.sh inside the benchmark container.
//
// claude-mem is Apache-2.0, see NOTICE.

const [src, n] = [process.argv[2], Number(process.argv[3] ?? 200)];
const { SessionStore } = await import(src + "/src/services/sqlite/SessionStore.ts");

const store = new SessionStore();
const id = store.createSDKSession("seed", "shop", "Fix the login timeout");
store.updateMemorySessionId(id, "mem-seed");
const t0 = Date.now() - n * 1000;
for (let i = 1; i <= n; i++) {
  store.storeObservation("mem-seed", "shop", {
    type: "change",
    title: `Ran cargo test step ${i}`,
    subtitle: `ok ${i}`,
    facts: [`cargo test step ${i} passed`],
    narrative: `The test step ${i} ran and printed ok ${i}.`,
    concepts: ["how-it-works"],
    files_read: [],
    files_modified: [],
  }, 1, 100, t0 + i * 1000, "seed");
}
console.log(`seeded ${n} observations`);
