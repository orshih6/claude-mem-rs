// The claude-mem side of the ACT-R comparison (scripts/compare-reinforce/run.sh).
// Runs inside the container with no network. It writes 91 days of work into a
// fresh claude-mem database with claude-mem's own SessionStore, with dedup on,
// so durable facts that are seen again are re-confirmed through claude-mem's
// real write path (Tier-0 title merge -> reinforceObservation). Then it asks
// claude-mem's real SessionStart selection (queryObservationsMulti) which
// observations it would inject, for several alphas and counts, and scores
// every row with claude-mem's blendedScore. Writes /out/result.json and
// /out/claude-mem.db.
//
// claude-mem is Apache-2.0, see NOTICE.

import { copyFileSync, mkdirSync, writeFileSync } from 'node:fs';

const src = process.argv[2] ?? '/claude-mem-src';
const dataDir = `${process.env.HOME}/.claude-mem`;
mkdirSync(dataDir, { recursive: true });
// Tier-0 dedup is what turns a repeat into a reinforcement; it is off by
// default in claude-mem.
writeFileSync(`${dataDir}/settings.json`, JSON.stringify({ CLAUDE_MEM_DEDUP_ENABLED: 'true' }));

const { SessionStore } = await import(`${src}/src/services/sqlite/SessionStore.ts`);
const { queryObservationsMulti } = await import(`${src}/src/services/context/ObservationCompiler.ts`);
const { loadContextConfig } = await import(`${src}/src/services/context/ContextConfigLoader.ts`);
const { blendedScore, rankByStrength } = await import(`${src}/src/services/reinforcement/rank.ts`);
const { ModeManager } = await import(`${src}/src/services/domain/ModeManager.ts`);
// The SessionStart hook loads the mode first (src/cli/handlers/context.ts).
ModeManager.getInstance().loadMode('code');

const DAY = 86_400_000;
const NOW = Date.now();
const DAYS = 90;
const ALPHAS = [0, 0.5, 1, 2];
const COUNTS = [50, 20];

// Deterministic PRNG (mulberry32), so both runs see the same plan.
let seed = 20261214;
function rand(): number {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = seed;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}

// 20 durable facts: created 30..90 days ago, seen again on 0..14 later days.
const facts = Array.from({ length: 20 }, (_, i) => {
  const created = 30 + Math.floor(rand() * 61);
  const k = Math.floor(rand() * 15);
  const again = new Set<number>();
  while (again.size < Math.min(k, created)) again.add(Math.floor(rand() * created));
  return { title: `Durable fact ${i + 1}`, created, again };
});

const store = new SessionStore();
const obs = (title: string, narrative: string) => ({
  type: 'discovery',
  title,
  subtitle: null,
  facts: [],
  narrative,
  concepts: ['how-it-works'],
  files_read: [],
  files_modified: [],
});

for (let d = DAYS; d >= 0; d--) {
  const id = store.createSDKSession(`c${d}`, 'shop', `work of day ${d}`);
  store.updateMemorySessionId(id, `m${d}`);
  const list = [obs(`Day ${d} note A`, `a ${d}`), obs(`Day ${d} note B`, `b ${d}`)];
  for (const f of facts) {
    if (f.created === d || f.again.has(d)) list.push(obs(f.title, `${f.title} seen on day ${d}`));
  }
  // d days before now.
  store.storeObservations(`m${d}`, 'shop', list, null, 1, 0, NOW - d * DAY);
}

const rows = store.db
  .prepare(
    `SELECT id, title, created_at_epoch, reinforcement_dates, occurrence_count FROM observations
     WHERE project = 'shop' ORDER BY created_at_epoch DESC, id DESC`,
  )
  .all() as { id: number; title: string; created_at_epoch: number; reinforcement_dates: string | null }[];

const scored = rows.map(r => ({
  title: r.title,
  created_at_epoch: r.created_at_epoch,
  reinforcement_dates: r.reinforcement_dates,
  scores: Object.fromEntries(ALPHAS.map(a => [String(a), blendedScore(r, new Date(NOW), a)])),
}));

// Pure ranking with a fixed "today", on the newest-first pool.
const ranked: Record<string, string[]> = {};
// The real SessionStart selection (SQL filters, pool, ranking; today = now).
const selected: Record<string, string[]> = {};
for (const a of ALPHAS) {
  for (const c of COUNTS) {
    const key = `alpha=${a},count=${c}`;
    ranked[key] = rankByStrength(rows, c, a, new Date(NOW)).map((r: { title: string }) => r.title);
    const config = { ...loadContextConfig(), totalObservationCount: c, reinforcementAlpha: a };
    selected[key] = queryObservationsMulti({ db: store.db }, ['shop'], config).map((r: { title: string }) => r.title);
  }
}

store.db.run('PRAGMA wal_checkpoint(TRUNCATE)');
store.close();
mkdirSync('/out', { recursive: true });
copyFileSync(`${dataDir}/claude-mem.db`, '/out/claude-mem.db');
writeFileSync(
  '/out/result.json',
  JSON.stringify({ today_ms: NOW, alphas: ALPHAS, counts: COUNTS, rows: scored, ranked, selected }, null, 1),
);
console.log(`claude-mem: ${rows.length} observations, ${facts.length} durable facts`);
