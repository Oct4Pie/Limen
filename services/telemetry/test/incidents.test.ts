import { env } from "cloudflare:test";
import { beforeEach, expect, it } from "vitest";
import { handle, retain } from "../src/index";
import { detectAlerts } from "../src/alerts";
import { SOURCE_DAILY_INCIDENTS } from "../src/incidents";
import fixture from "./fixtures/incident-hang.json";

const now = Date.UTC(2026, 11, 5, 12), day = Math.floor(now / 86400000);
const token = "test-admin-token-0123456789abcdef0123456789";
let counter = 0;
const ip = () => `198.19.${++counter >> 8}.${counter & 255}`;
const id = () => crypto.randomUUID().replaceAll("-", "");
async function post(value: unknown, address = ip(), at = now) {
  return handle(new Request("https://incidents.test/v1/incidents", {
    method: "POST", headers: { "cf-connecting-ip": address, "content-type": "application/json" }, body: JSON.stringify(value),
  }), env, at);
}
const admin = async (path: string) => handle(new Request(`https://incidents.test${path}`, {
  headers: { "cf-connecting-ip": ip(), authorization: `Bearer ${token}` },
}), env, now);

beforeEach(async () => {
  await env.DB.batch(["incident_seen", "incident_sources", "daily_incidents", "alerts", "controls"].map((t) => env.DB.prepare(`DELETE FROM ${t}`)));
});

it("counts each incident once and lists it for the admin only", async () => {
  const event = { ...fixture, incident_id: id() };
  expect(await (await post(event)).json()).toEqual({ counted: true });
  expect(await (await post(event)).json()).toEqual({ counted: false, duplicate: true });
  await post({ ...fixture, incident_id: id() });
  const rows = await env.DB.prepare("SELECT app_id,class,detail,route,count FROM daily_incidents").all();
  expect(rows.results).toEqual([{ app_id: 230410, class: "hang", detail: "no-frames", route: "dxvk-kk", count: 2 }]);
  expect((await handle(new Request("https://incidents.test/v1/admin/incidents", { headers: { "cf-connecting-ip": ip() } }), env, now)).status).toBe(404);
  const listed = await (await admin("/v1/admin/incidents")).json() as { totals: unknown[]; incidents: { date: string }[] };
  expect(listed.totals).toEqual([{ class: "hang", detail: "no-frames", count: 2 }]);
  expect(listed.incidents[0].date).toBe("2026-12-05");
  const dashboard = await (await admin("/v1/admin/dashboard")).json() as { incidents: { count: number }[] };
  expect(dashboard.incidents[0].count).toBe(2);
});

it("rejects free text, mismatched details, exceptions outside crashes and unknown fields", async () => {
  for (const bad of [
    { detail: "no-first-frame" },
    { windows_exception: "c0000005" },
    { route: "~/Games/someone" },
    { app_version: "0.1 beta" },
    { note: "it froze" },
    { steam_app_id: 480 },
    { incident_id: "x".repeat(32) },
  ]) expect((await post({ ...fixture, incident_id: id(), ...bad })).status).toBe(400);
  const crash = { ...fixture, incident_id: id(), class: "game-crash", detail: "windows-exception", windows_exception: "c0000005" };
  expect((await post(crash)).status).toBe(200);
  const app = { ...fixture, incident_id: id(), class: "app-crash", detail: "vmm", steam_app_id: null, route: null };
  expect((await post(app)).status).toBe(200);
  expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM daily_incidents WHERE app_id=0").first("n")).toBe(1);
});

it("caps one sender's day, honours the pause control and ages out", async () => {
  const address = "203.0.113.9";
  // Fill the sender's cap directly: the rate limiter allows few requests a minute.
  const { sourceTag } = await import("../src/abuse");
  await env.DB.prepare("INSERT INTO incident_sources VALUES (?,?,?)").bind(day, await sourceTag(env.SOURCE_TAG_SECRET!, address, day), SOURCE_DAILY_INCIDENTS).run();
  expect(await (await post({ ...fixture, incident_id: id() }, address)).json()).toEqual({ counted: false, duplicate: false });
  await env.DB.prepare("INSERT INTO controls VALUES ('incidents','paused')").run();
  expect((await post({ ...fixture, incident_id: id() })).status).toBe(503);
  await env.DB.prepare("DELETE FROM controls").run();
  expect((await post({ ...fixture, incident_id: id() })).status).toBe(200);
  await retain(env, now + 15 * 86400000);
  expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM incident_seen").first("n")).toBe(0);
  expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM incident_sources").first("n")).toBe(0);
  expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM daily_incidents").first("n")).toBe(1);
});

it("alerts on a problem kind that is new for a game", async () => {
  await env.DB.prepare("INSERT INTO daily_incidents VALUES (?,?,?,?,?,?,?,?)").bind(day, 230410, "renderer-failure", "device-lost", "dxvk-kk", "0.1.0", "", 6).run();
  await detectAlerts(env, now + 86400000);
  const alert = await env.DB.prepare("SELECT kind,detail FROM alerts").first<{ kind: string; detail: string }>();
  expect(alert?.kind).toBe("new-incident");
  expect(JSON.parse(alert!.detail)).toEqual({ steam_app_id: 230410, class: "renderer-failure", detail: "device-lost", count: 6 });
});
