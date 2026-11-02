import { env } from "cloudflare:test";
import { beforeEach, describe, expect, it } from "vitest";
import fixture from "./fixtures/upload-event-full.json";
import { handle, retain } from "../src/index";

const NOW = Date.UTC(2026, 10, 1, 12);
const DAY = 86_400_000;

type Event = typeof fixture & Record<string, unknown>;

beforeEach(async () => {
  await env.DB.batch(["seen_events", "configs", "daily_stats", "daily_exceptions"]
    .map((table) => env.DB.prepare(`DELETE FROM ${table}`)));
  const listing = await env.RAW.list();
  if (listing.objects.length) await env.RAW.delete(listing.objects.map((o) => o.key));
});

function event(overrides: Record<string, unknown> = {}): Event {
  const id = crypto.randomUUID().replaceAll("-", "");
  return { ...structuredClone(fixture), event_id: id, ...overrides } as Event;
}

function post(events: unknown[], init: RequestInit = {}, now = NOW) {
  return handle(new Request("https://telemetry.example/v1/events", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ schema_version: 1, events }),
    ...init,
  }), env, now);
}

async function get(path: string, headers: Record<string, string> = {}) {
  const response = await handle(new Request(`https://telemetry.example${path}`, { headers }), env, NOW);
  return { status: response.status, body: await response.json() as any, headers: response.headers };
}

describe("uploads", () => {
  it("accepts the app's own upload event and counts it once", async () => {
    const one = event();
    const first = await post([one, one]);
    expect(first.status).toBe(200);
    expect(await first.json()).toEqual({ accepted: 1, duplicates: 1 });
    const retry = await post([one]);
    expect(await retry.json()).toEqual({ accepted: 0, duplicates: 1 });
    const row = await env.DB.prepare("SELECT * FROM daily_stats WHERE app_id = 570").first<any>();
    expect(row).toMatchObject({ sessions: 1, worked: 1, clean_exit: 1, fps_90_up: 1, played_seconds: 1834 });
    const exception = await env.DB.prepare("SELECT * FROM daily_exceptions").first<any>();
    expect(exception).toMatchObject({ app_id: 570, exception: "c0000005", count: 1 });
  });

  it("keeps an anonymous raw copy and nothing about the caller", async () => {
    const response = await post([event()], {
      headers: { "content-type": "application/json", "cf-connecting-ip": "203.0.113.9", "user-agent": "curl/8" },
    });
    expect(response.status).toBe(200);
    const listing = await env.RAW.list({ prefix: "raw/2026-11-01/" });
    expect(listing.objects).toHaveLength(1);
    const text = await (await env.RAW.get(listing.objects[0].key))!.text();
    expect(text).not.toContain("203.0.113.9");
    expect(text).not.toContain("curl");
    expect(JSON.parse(text.trim()).steam_app_id).toBe(570);
  });

  it("rejects anything outside the app's schema", async () => {
    expect((await post([event({ extra: true })])).status).toBe(400);
    expect((await post([event({ steam_app_id: 480 })])).status).toBe(400);
    expect((await post([event({ outcomes: ["hang"] })])).status).toBe(400);
    const performance = { ...fixture.performance, fps_from_desktop: 1 };
    expect((await post([event({ performance })])).status).toBe(400);
    expect((await post([], {})).status).toBe(400);
    expect((await post(Array.from({ length: 33 }, () => event()))).status).toBe(400);
    expect((await post([event()], { headers: { "content-type": "text/plain" } })).status).toBe(415);
    const huge = "x".repeat(1024 * 1024 + 1);
    expect((await post([event({ app_version: huge })])).status).toBe(413);
    expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM daily_stats").first("n")).toBe(0);
  });

  it("accepts older apps that omit the compiler fields", async () => {
    const old = event();
    delete (old as any).compiler;
    delete (old as any).compiler_policy;
    expect((await post([old])).status).toBe(200);
  });
});

describe("public answers", () => {
  async function sessions(count: number, overrides: Record<string, unknown>) {
    await post(Array.from({ length: count }, () => event(overrides)));
  }

  it("shows popular and working settings only with enough sessions behind them", async () => {
    const dxvk = { steam_app_id: 12210, requested_route: "dxvk-kosmickrisp", windows_exception: null };
    const dxmt = { steam_app_id: 12210, requested_route: "dxmt", windows_exception: null };
    await sessions(4, dxmt);
    let summary = await get("/v1/titles/12210");
    expect(summary.body.configs).toEqual([]);
    expect(summary.body.popular).toBeNull();
    expect(summary.headers.get("access-control-allow-origin")).toBe("*");

    await sessions(1, dxmt);
    await sessions(4, { ...dxvk, outcome: "game-crash", outcomes: ["game-crash"] });
    await sessions(3, dxvk);
    summary = await get("/v1/titles/12210");
    expect(summary.body.sessions).toBe(12);
    expect(summary.body.popular.settings.route).toBe("dxvk-kosmickrisp");
    expect(summary.body.popular.failures["game-crash"]).toBe(0.571);
    expect(summary.body.working.settings.route).toBe("dxmt");
    expect(summary.body.working.worked).toBe(1);
    expect(summary.body.working.frame_rate.median).toBe("90-up");

    const list = await get("/v1/titles");
    expect(list.body.titles).toEqual([{ steam_app_id: 12210, sessions: 12, worked: 0.667 }]);
  });

  it("does not count interrupted or short sessions as working", async () => {
    await sessions(5, { steam_app_id: 440, duration_seconds: 30 });
    await sessions(5, { steam_app_id: 440, outcome: "interrupted", outcomes: ["interrupted"] });
    const summary = await get("/v1/titles/440");
    expect(summary.body.popular.sessions).toBe(10);
    expect(summary.body.popular.worked).toBe(0);
    expect(summary.body.working).toBeNull();
  });

  it("keeps per-runtime detail and exception codes behind the admin token", async () => {
    await post([event({ steam_app_id: 730 })]);
    expect((await get("/v1/admin/titles/730")).status).toBe(404);
    expect((await get("/v1/admin/titles/730", { authorization: "Bearer wrong" })).status).toBe(404);
    const detail = await get("/v1/admin/titles/730", { authorization: `Bearer ${env.ADMIN_TOKEN}` });
    expect(detail.status).toBe(200);
    expect(detail.body.configs[0].runtime_version).toBe("5");
    expect(detail.body.windows_exceptions).toEqual([{ exception: "c0000005", count: 1 }]);
  });
});

describe("retention", () => {
  it("drops old event IDs, old totals and expired raw copies", async () => {
    const old = NOW - 800 * DAY;
    await post([event({ steam_app_id: 10 })], {}, old);
    await post([event({ steam_app_id: 20 })], {}, NOW - 40 * DAY);
    await post([event({ steam_app_id: 30 })], {}, NOW);
    await retain(env, NOW);
    const apps = await env.DB.prepare("SELECT DISTINCT app_id FROM daily_stats ORDER BY app_id").all<any>();
    expect(apps.results.map((r) => r.app_id)).toEqual([20, 30]);
    expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM seen_events").first("n")).toBe(1);
    const fortyDays = new Date(NOW - 40 * DAY).toISOString().slice(0, 10);
    expect((await env.RAW.list({ prefix: `raw/${fortyDays}/` })).objects).toHaveLength(0);
    expect((await env.RAW.list({ prefix: "raw/2026-11-01/" })).objects).toHaveLength(1);
  });
});
