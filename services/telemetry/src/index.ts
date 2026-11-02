// Limen's anonymous session-summary service. Nothing here logs or stores the
// caller's address, user agent or cookies. The address is a transient rate-limiter
// key and the input of a keyed, daily sender tag (src/abuse.ts); only the tag
// reaches D1, for at most two days.
import { MIN_SECRET_LENGTH, PROOF_HEADER, proofValid, sourceTag } from "./abuse";
import { dayNumber, type Limits, sessionOutcome, sessionStatements, statementCount } from "./aggregate";
import { RAW_VERSION, type RawLine } from "./rebuild";
import { titleDetail, titleList, titleSummary } from "./titles";
import { Invalid, type Json, validateBatch } from "./validate";

export interface Env {
  DB: D1Database;
  RAW: R2Bucket;
  /** Per address. Uploads and reads fail closed without these bindings. */
  UPLOAD_LIMIT?: RateLimit;
  /** One shared key; Cloudflare counts it per location, so it is approximate. */
  GLOBAL_UPLOAD_LIMIT?: RateLimit;
  READ_LIMIT?: RateLimit;
  ADMIN_TOKEN?: string;
  /** Secret key for sender tags; uploads fail closed without it. */
  SOURCE_TAG_SECRET?: string;
  /** "false" rejects uploads (the `controls` row does the same without a deploy). */
  UPLOADS_ENABLED: string;
  REQUIRE_PROOF_OF_WORK: string;
  PROOF_OF_WORK_BITS: string;
  RAW_RETENTION_DAYS: string;
  AGGREGATE_RETENTION_DAYS: string;
  PUBLIC_MINIMUM_SESSIONS: string;
  PUBLIC_MINIMUM_SOURCES: string;
  SOURCE_DAILY_SESSIONS: string;
  MAX_DAILY_ROWS: string;
  MAX_DAILY_TITLES: string;
  MAX_DAILY_EXCEPTION_KEYS: string;
}

const MAX_BODY = 1024 * 1024;

function json(body: unknown, status = 200, headers: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json; charset=utf-8", "cache-control": "no-store", ...headers },
  });
}

const PUBLIC = { "access-control-allow-origin": "*", "cache-control": "public, max-age=3600" };

async function readBody(request: Request): Promise<Uint8Array | null> {
  const declared = Number(request.headers.get("content-length") ?? "0");
  if (declared > MAX_BODY || !request.body) return declared > MAX_BODY ? null : new Uint8Array();
  const reader = request.body.getReader();
  const chunks: Uint8Array[] = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > MAX_BODY) {
      await reader.cancel();
      return null;
    }
    chunks.push(value);
  }
  const all = new Uint8Array(size);
  let offset = 0;
  for (const chunk of chunks) {
    all.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return all;
}

function setting(value: string | undefined, fallback: number, floor = 1): number {
  const n = Number(value);
  return Math.max(floor, Number.isFinite(n) && n > 0 ? Math.floor(n) : fallback);
}

function limits(env: Env): Limits {
  return {
    sourceSessions: setting(env.SOURCE_DAILY_SESSIONS, 10),
    dailyRows: setting(env.MAX_DAILY_ROWS, 5000),
    dailyTitles: setting(env.MAX_DAILY_TITLES, 2000),
    dailyExceptionKeys: setting(env.MAX_DAILY_EXCEPTION_KEYS, 1000),
  };
}

/** Rejected uploads/sessions per day and reason, for the daily report. */
async function countRejects(env: Env, day: number, reasons: Record<string, number>): Promise<void> {
  const entries = Object.entries(reasons).filter(([, n]) => n > 0);
  if (!entries.length) return;
  await env.DB.batch(entries.map(([reason, n]) => env.DB.prepare(
    `INSERT INTO daily_rejects (day, reason, count) VALUES (?, ?, ?)
     ON CONFLICT (day, reason) DO UPDATE SET count = count + excluded.count`,
  ).bind(day, reason, n)));
}

const UNAVAILABLE = { "retry-after": "3600" };

async function acceptEvents(request: Request, env: Env, now: number): Promise<Response> {
  if (!(request.headers.get("content-type") ?? "").startsWith("application/json")) {
    return json({ error: "expected application/json" }, 415);
  }
  if (env.UPLOADS_ENABLED === "false") return json({ error: "uploads paused" }, 503, UNAVAILABLE);
  const secret = env.SOURCE_TAG_SECRET;
  if (!env.UPLOAD_LIMIT || !env.GLOBAL_UPLOAD_LIMIT || !secret || secret.length < MIN_SECRET_LENGTH) {
    return json({ error: "uploads unavailable" }, 503, UNAVAILABLE);
  }
  // Cloudflare always sets this at the edge; without it there is no sender to limit.
  const address = request.headers.get("cf-connecting-ip");
  if (!address) return json({ error: "forbidden" }, 403);
  // Not counted in D1: a flood must not turn into database writes.
  if (!(await env.UPLOAD_LIMIT.limit({ key: address })).success) {
    return json({ error: "too many uploads" }, 429, { "retry-after": "60" });
  }
  const day = dayNumber(now);
  if (!(await env.GLOBAL_UPLOAD_LIMIT.limit({ key: "all" })).success) {
    await countRejects(env, day, { "global-limit": 1 });
    return json({ error: "too many uploads" }, 429, { "retry-after": "300" });
  }
  const paused = await env.DB.prepare("SELECT value FROM controls WHERE name = 'uploads'").first<string>("value");
  if (paused === "paused") return json({ error: "uploads paused" }, 503, UNAVAILABLE);
  let bytes: Uint8Array | null;
  let text: string;
  try {
    bytes = await readBody(request);
    text = bytes === null ? "" : new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(bytes);
  } catch {
    await countRejects(env, day, { invalid: 1 });
    return json({ error: "body is not UTF-8" }, 400);
  }
  if (bytes === null) {
    await countRejects(env, day, { "too-large": 1 });
    return json({ error: "batch too large" }, 413);
  }
  let sessions;
  let events: Json[];
  try {
    const parsed = JSON.parse(text) as Json;
    sessions = validateBatch(parsed);
    events = (parsed as { events: Json[] }).events;
  } catch (error) {
    if (error instanceof Invalid || error instanceof SyntaxError) {
      await countRejects(env, day, { invalid: 1 });
      return json({ error: "invalid batch" }, 400);
    }
    throw error;
  }
  const proof = request.headers.get(PROOF_HEADER);
  if ((proof !== null || env.REQUIRE_PROOF_OF_WORK === "true")
      && !(await proofValid(proof, bytes, now, setting(env.PROOF_OF_WORK_BITS, 20)))) {
    await countRejects(env, day, { proof: 1 });
    return json({ error: "proof of work required" }, 400);
  }
  const source = await sourceTag(secret, address, day);
  const limit = limits(env);
  const results = await env.DB.batch(
    (await Promise.all(sessions.map((s) => sessionStatements(env.DB, s, day, source, limit)))).flat(),
  );
  const tally = { accepted: 0, duplicate: 0, capped: 0, "over-limit": 0 };
  let exceptionsDropped = 0;
  const raw: string[] = [];
  let offset = 0;
  sessions.forEach((session, index) => {
    const outcome = sessionOutcome(session, results, offset);
    offset += statementCount(session);
    tally[outcome.state] += 1;
    if (outcome.state !== "accepted") return;
    if (session.windows_exception && !outcome.exception_recorded) exceptionsDropped += 1;
    const { state: _state, ...decisions } = outcome;
    const line: RawLine = { raw_version: RAW_VERSION, day, outcome: decisions, session, event: events[index] };
    raw.push(JSON.stringify(line));
  });
  const rejects: Record<string, number> = {
    "source-cap": tally.capped, "over-limit": tally["over-limit"], "exception-keys": exceptionsDropped,
  };
  // Only accepted sessions are kept raw, in validated form with the decisions
  // above, so totals can be rebuilt without double counting (src/rebuild.ts).
  // A failed write is counted; the totals are already committed.
  if (raw.length) {
    const key = `raw/${new Date(now).toISOString().slice(0, 10)}/${crypto.randomUUID()}.ndjson`;
    const put = () => env.RAW.put(key, raw.join("\n") + "\n", { httpMetadata: { contentType: "application/x-ndjson" } });
    try {
      await put().catch(put);
    } catch {
      rejects["raw-write-failed"] = raw.length;
    }
  }
  await countRejects(env, day, rejects);
  return json({ accepted: tally.accepted, duplicates: tally.duplicate, limited: tally.capped + tally["over-limit"] });
}

function authorized(request: Request, env: Env): boolean {
  const token = env.ADMIN_TOKEN;
  const header = request.headers.get("authorization") ?? "";
  if (!token || token.length < 32 || !header.startsWith("Bearer ")) return false;
  const given = new TextEncoder().encode(header.slice(7));
  const expected = new TextEncoder().encode(token);
  if (given.byteLength !== expected.byteLength) return false;
  return crypto.subtle.timingSafeEqual(given, expected);
}

function appId(text: string): number | null {
  if (!/^[1-9][0-9]{0,9}$/.test(text)) return null;
  const id = Number(text);
  return id <= 0xffffffff ? id : null;
}

export async function handle(request: Request, env: Env, now = Date.now()): Promise<Response> {
  const url = new URL(request.url);
  const minimum = { sessions: setting(env.PUBLIC_MINIMUM_SESSIONS, 5, 5), sources: setting(env.PUBLIC_MINIMUM_SOURCES, 3, 3) };
  const today = dayNumber(now);
  if (url.pathname === "/v1/events") {
    return request.method === "POST" ? acceptEvents(request, env, now) : json({ error: "use POST" }, 405);
  }
  if (request.method === "OPTIONS" && url.pathname.startsWith("/v1/titles")) {
    return new Response(null, { status: 204, headers: { ...PUBLIC, "access-control-allow-methods": "GET" } });
  }
  if (request.method !== "GET") return json({ error: "not found" }, 404);
  const title = url.pathname.match(/^\/v1\/titles\/([0-9]+)$/);
  const admin = url.pathname.match(/^\/v1\/admin\/titles\/([0-9]+)$/);
  if (url.pathname !== "/v1/titles" && !title && !admin) return json({ error: "not found" }, 404);
  // Every read queries D1, so reads are limited per address before that.
  const address = request.headers.get("cf-connecting-ip");
  if (!env.READ_LIMIT || !address) return json({ error: "unavailable" }, 503, UNAVAILABLE);
  if (!(await env.READ_LIMIT.limit({ key: address })).success) {
    return json({ error: "too many requests" }, 429, { "retry-after": "60" });
  }
  if (url.pathname === "/v1/titles") return json(await titleList(env.DB, today, minimum), 200, PUBLIC);
  if (title) {
    const id = appId(title[1]);
    return id ? json(await titleSummary(env.DB, id, today, minimum), 200, PUBLIC) : json({ error: "not found" }, 404);
  }
  if (!admin || !authorized(request, env)) return json({ error: "not found" }, 404);
  const id = appId(admin[1]);
  return id ? json(await titleDetail(env.DB, id, today)) : json({ error: "not found" }, 404);
}

const SOURCE_BUCKETS: [string, number][] = [["1", 1], ["2-3", 3], ["4-9", 9], ["10-31", 31], ["32+", Infinity]];

/**
 * The anomaly summary for one finished day, from that day's tag rows before
 * they are deleted. It holds counts only: no tags, no event IDs.
 */
export async function dailyReport(env: Env, day: number) {
  const cap = limits(env).sourceSessions;
  const count = (sql: string) => env.DB.prepare(sql).bind(day).first<number>("n");
  const perSource = await env.DB.prepare(
    "SELECT SUM(sessions) AS n, MAX(sessions) AS top FROM source_caps WHERE day = ? GROUP BY source",
  ).bind(day).all<{ n: number; top: number }>();
  const buckets = Object.fromEntries(SOURCE_BUCKETS.map(([name]) => [name, 0]));
  for (const { n } of perSource.results) buckets[SOURCE_BUCKETS.find(([, high]) => n <= high)![0]] += 1;
  // Games where one source supplied more than half of at least ten sessions.
  const concentrated = await env.DB.prepare(
    `SELECT app_id, SUM(sessions) AS sessions, MAX(sessions) AS top FROM source_caps WHERE day = ?
     GROUP BY app_id HAVING SUM(sessions) >= 10 AND MAX(sessions) * 2 > SUM(sessions)
     ORDER BY SUM(sessions) DESC LIMIT 20`,
  ).bind(day).all<{ app_id: number; sessions: number; top: number }>();
  const rejects = await env.DB.prepare("SELECT reason, count FROM daily_rejects WHERE day = ? ORDER BY reason")
    .bind(day).all<{ reason: string; count: number }>();
  return {
    day: new Date(day * 86_400_000).toISOString().slice(0, 10),
    accepted_sessions: (await count("SELECT COALESCE(SUM(sessions), 0) AS n FROM daily_stats WHERE day = ?")) ?? 0,
    sources: perSource.results.length,
    sessions_per_source: buckets,
    sources_at_game_cap: (await env.DB.prepare("SELECT COUNT(*) AS n FROM source_caps WHERE day = ? AND sessions >= ?")
      .bind(day, cap).first<number>("n")) ?? 0,
    concentrated_titles: concentrated.results,
    rejects: Object.fromEntries(rejects.results.map((r) => [r.reason, r.count])),
    size: {
      rows: (await count("SELECT COUNT(*) AS n FROM daily_stats WHERE day = ?")) ?? 0,
      titles: (await count("SELECT COUNT(*) AS n FROM daily_app_sources WHERE day = ?")) ?? 0,
      exception_keys: (await count("SELECT COUNT(*) AS n FROM daily_exceptions WHERE day = ?")) ?? 0,
    },
  };
}

/** Daily cron: reports finished days, drops their sender tags, then applies retention. */
export async function retain(env: Env, now: number): Promise<void> {
  const today = dayNumber(now);
  const aggregateDays = setting(env.AGGREGATE_RETENTION_DAYS, 730);
  const rawDays = setting(env.RAW_RETENTION_DAYS, 30);
  const pending = await env.DB.prepare(
    `SELECT day FROM (SELECT day FROM source_caps UNION SELECT day FROM daily_rejects)
     WHERE day < ? AND day NOT IN (SELECT day FROM daily_reports) ORDER BY day`,
  ).bind(today).all<{ day: number }>();
  for (const { day } of pending.results) {
    await env.DB.prepare("INSERT OR REPLACE INTO daily_reports (day, report) VALUES (?, ?)")
      .bind(day, JSON.stringify(await dailyReport(env, day))).run();
  }
  const old = today - aggregateDays;
  await env.DB.batch([
    env.DB.prepare("DELETE FROM source_caps WHERE day < ?").bind(today),
    env.DB.prepare("DELETE FROM source_configs WHERE day < ?").bind(today),
    // Event IDs outlive raw copies, so an event cannot be counted twice
    // while a rebuild could still see it.
    env.DB.prepare("DELETE FROM seen_events WHERE day < ?").bind(today - Math.max(14, rawDays)),
    ...["daily_stats", "daily_exceptions", "daily_sources", "daily_app_sources", "daily_rejects", "daily_reports"]
      .map((table) => env.DB.prepare(`DELETE FROM ${table} WHERE day < ?`).bind(old)),
    env.DB.prepare("DELETE FROM configs WHERE config_id NOT IN (SELECT DISTINCT config_id FROM daily_stats)"),
  ]);
  // Sweep a month of expired day prefixes, so a missed run is caught up later.
  for (let age = rawDays + 1; age <= rawDays + 31; age += 1) {
    const prefix = `raw/${new Date(now - age * 86_400_000).toISOString().slice(0, 10)}/`;
    let cursor: string | undefined;
    do {
      const listing = await env.RAW.list({ prefix, cursor, limit: 1000 });
      if (listing.objects.length) await env.RAW.delete(listing.objects.map((o) => o.key));
      cursor = listing.truncated ? listing.cursor : undefined;
    } while (cursor);
  }
}

export default {
  fetch: (request: Request, env: Env) => handle(request, env),
  scheduled: (_controller: ScheduledController, env: Env, ctx: ExecutionContext) => {
    ctx.waitUntil(retain(env, Date.now()));
  },
} satisfies ExportedHandler<Env>;
