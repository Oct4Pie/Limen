// Limen's anonymous session-summary service. Nothing here reads, logs or stores the
// caller's address, user agent or cookies; the address is only a transient key for
// Cloudflare's in-memory rate limiter.
import { dayNumber, sessionStatements } from "./aggregate";
import { titleDetail, titleList, titleSummary } from "./titles";
import { Invalid, type Json, validateBatch } from "./validate";

export interface Env {
  DB: D1Database;
  RAW: R2Bucket;
  UPLOAD_LIMIT?: RateLimit;
  ADMIN_TOKEN?: string;
  RAW_RETENTION_DAYS: string;
  AGGREGATE_RETENTION_DAYS: string;
  PUBLIC_MINIMUM_SESSIONS: string;
}

const MAX_BODY = 1024 * 1024;
const SEEN_RETENTION_DAYS = 14;

function json(body: unknown, status = 200, headers: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json; charset=utf-8", "cache-control": "no-store", ...headers },
  });
}

const PUBLIC = { "access-control-allow-origin": "*", "cache-control": "public, max-age=3600" };

async function readBody(request: Request): Promise<string | null> {
  const declared = Number(request.headers.get("content-length") ?? "0");
  if (declared > MAX_BODY || !request.body) return declared > MAX_BODY ? null : "";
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
  return new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(all);
}

async function acceptEvents(request: Request, env: Env, now: number): Promise<Response> {
  if (!(request.headers.get("content-type") ?? "").startsWith("application/json")) {
    return json({ error: "expected application/json" }, 415);
  }
  const address = request.headers.get("cf-connecting-ip");
  if (env.UPLOAD_LIMIT && address && !(await env.UPLOAD_LIMIT.limit({ key: address })).success) {
    return json({ error: "too many uploads" }, 429, { "retry-after": "60" });
  }
  let text: string | null;
  try {
    text = await readBody(request);
  } catch {
    return json({ error: "body is not UTF-8" }, 400);
  }
  if (text === null) return json({ error: "batch too large" }, 413);
  let sessions;
  try {
    sessions = validateBatch(JSON.parse(text) as Json);
  } catch (error) {
    if (error instanceof Invalid || error instanceof SyntaxError) return json({ error: "invalid batch" }, 400);
    throw error;
  }
  const day = dayNumber(now);
  const results = await env.DB.batch(
    (await Promise.all(sessions.map((s) => sessionStatements(env.DB, s, day)))).flat(),
  );
  // Each session's seen_events insert is the second statement of its group.
  let accepted = 0;
  let index = 0;
  for (const session of sessions) {
    if (results[index + 1].meta.changes === 1) accepted += 1;
    index += session.windows_exception ? 4 : 3;
  }
  // Raw summaries are already anonymous; they let totals be rebuilt if a bug
  // in this service miscounts. Deleted after RAW_RETENTION_DAYS.
  const date = new Date(now).toISOString().slice(0, 10);
  const parsed = JSON.parse(text) as { events: Json[] };
  await env.RAW.put(`raw/${date}/${crypto.randomUUID()}.ndjson`,
    parsed.events.map((event) => JSON.stringify(event)).join("\n") + "\n",
    { httpMetadata: { contentType: "application/x-ndjson" } });
  return json({ accepted, duplicates: sessions.length - accepted });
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
  const minimum = Math.max(5, Number(env.PUBLIC_MINIMUM_SESSIONS) || 5);
  const today = dayNumber(now);
  if (url.pathname === "/v1/events") {
    return request.method === "POST" ? acceptEvents(request, env, now) : json({ error: "use POST" }, 405);
  }
  if (request.method === "OPTIONS" && url.pathname.startsWith("/v1/titles")) {
    return new Response(null, { status: 204, headers: { ...PUBLIC, "access-control-allow-methods": "GET" } });
  }
  if (request.method !== "GET") return json({ error: "not found" }, 404);
  if (url.pathname === "/v1/titles") return json(await titleList(env.DB, today, minimum), 200, PUBLIC);
  const title = url.pathname.match(/^\/v1\/titles\/([0-9]+)$/);
  if (title) {
    const id = appId(title[1]);
    return id ? json(await titleSummary(env.DB, id, today, minimum), 200, PUBLIC) : json({ error: "not found" }, 404);
  }
  const admin = url.pathname.match(/^\/v1\/admin\/titles\/([0-9]+)$/);
  if (admin) {
    if (!authorized(request, env)) return json({ error: "not found" }, 404);
    const id = appId(admin[1]);
    return id ? json(await titleDetail(env.DB, id, today)) : json({ error: "not found" }, 404);
  }
  return json({ error: "not found" }, 404);
}

/** Daily retention. The R2 lifecycle rule is the primary raw deletion; this is its backstop. */
export async function retain(env: Env, now: number): Promise<void> {
  const today = dayNumber(now);
  const aggregateDays = Number(env.AGGREGATE_RETENTION_DAYS) || 730;
  const rawDays = Number(env.RAW_RETENTION_DAYS) || 30;
  await env.DB.batch([
    env.DB.prepare("DELETE FROM seen_events WHERE day < ?").bind(today - SEEN_RETENTION_DAYS),
    env.DB.prepare("DELETE FROM daily_stats WHERE day < ?").bind(today - aggregateDays),
    env.DB.prepare("DELETE FROM daily_exceptions WHERE day < ?").bind(today - aggregateDays),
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
