import { env } from "cloudflare:test";
import { beforeEach, expect, it } from "vitest";
import { handle, retain } from "../src/index";
import { compatibilityStatus, refreshAntiCheat } from "../src/community";
import fixture from "./fixtures/upload-event-full.json";
const now = Date.UTC(2026,10,3,12), day = Math.floor(now/86400000);
let counter = 0;
const ip = () => `198.18.${++counter >> 8}.${counter & 255}`;
async function request(path: string, value?: unknown, address = ip(), at = now) {
  return handle(new Request(`https://community.test${path}`, {method:value ? "POST":"GET",headers:{"cf-connecting-ip":address,"content-type":"application/json"},body:value ? JSON.stringify(value):undefined}),env,at);
}
beforeEach(async () => {
  await env.DB.batch(["daily_ratings","ratings","rating_sessions","request_votes","daily_requests","slice_sources","daily_slices","anti_cheat"].map((t)=>env.DB.prepare(`DELETE FROM ${t}`)));
  await caches.default.delete(new Request("https://community.test/cache/compat-v1/5/3"));
});
it("uses the documented status thresholds and anti-cheat priority",()=>{
  expect(compatibilityStatus(1,{},false,false)).toBe("Not enough reports");
  expect(compatibilityStatus(1,{},false,true)).toBe("Blocked by anti-cheat");
  expect(compatibilityStatus(.8,{broken:1,perfect:9},true,false)).toBe("Runs");
  expect(compatibilityStatus(.4,{},true,false)).toBe("Runs with issues");
  expect(compatibilityStatus(.399,{},true,false)).toBe("Fails");
  expect(compatibilityStatus(1,{broken:5,perfect:5},true,false)).toBe("Fails");
});
it("joins ratings only to accepted sessions, replaces once, rejects expired and strict bodies",async()=>{
  const id = crypto.randomUUID().replaceAll("-","");
  const rating = {schema_version:1,event_id:id,rating:"perfect"};
  expect((await request("/v1/ratings",rating)).status).toBe(404);
  expect((await request("/v1/events",{schema_version:1,events:[{...fixture,event_id:id}]})).status).toBe(200);
  expect((await request("/v1/ratings",rating)).status).toBe(200);
  expect((await request("/v1/ratings",{...rating,rating:"broken"})).status).toBe(200);
  expect((await request("/v1/ratings",{...rating,rating:"broken"})).status).toBe(200);
  const rows = await env.DB.prepare("SELECT rating,count FROM daily_ratings ORDER BY rating").all();
  expect(rows.results).toEqual([{rating:"broken",count:1},{rating:"perfect",count:0}]);
  expect((await request("/v1/ratings",{...rating,extra:1})).status).toBe(400);
  expect((await request("/v1/ratings",rating,ip(),now+8*86400000)).status).toBe(404);
  await retain(env,now+8*86400000);
  expect(await env.DB.prepare("SELECT count(*) AS n FROM ratings").first("n")).toBe(0);
  expect(await env.DB.prepare("SELECT SUM(count) AS n FROM daily_ratings").first("n")).toBe(1);
});
it("counts one request per sender, game and day and enforces daily global cap",async()=>{
  const address = ip();
  expect(await (await request("/v1/requests",{steam_app_id:570},address)).json()).toEqual({counted:true});
  expect(await (await request("/v1/requests",{steam_app_id:570},address)).json()).toEqual({counted:false});
  expect(await (await request("/v1/requests",{steam_app_id:570},address,now+86400000)).json()).toEqual({counted:true});
  await env.DB.prepare("UPDATE daily_requests SET votes=10000 WHERE day=?").bind(day).run();
  expect(await (await request("/v1/requests",{steam_app_id:730})).json()).toEqual({counted:false});
  expect((await request("/v1/requests",{steam_app_id:480})).status).toBe(400);
  expect((await request("/v1/requests")).status).toBe(200);
});
it("rejects foreign origins and fails closed without rate bindings",async()=>{
  expect((await handle(new Request("https://community.test/v1/requests",{method:"POST",headers:{origin:"https://bad.test"},body:"{}"}),env,now)).status).toBe(403);
  expect((await handle(new Request("https://community.test/v1/compat"),{...env,READ_LIMIT:undefined},now)).status).toBe(503);
});
it("refreshes anti-cheat atomically, keeps old data after malformed downloads",async()=>{
  const data = Array.from({length:110},(_,i)=>({storeIds:{steam:String(7000+i)},status:i===0?"Denied":"Supported"}));
  await refreshAntiCheat(env,now, (async()=>Response.json(data)) as typeof fetch);
  expect(await env.DB.prepare("SELECT status FROM anti_cheat WHERE app_id=7000").first("status")).toBe("blocked");
  const game = await (await request("/v1/compat/7000")).json();
  expect(game).toMatchObject({status:"Blocked by anti-cheat"});
  await expect(refreshAntiCheat(env,now,(async()=>Response.json([])) as typeof fetch)).rejects.toThrow();
  expect(await env.DB.prepare("SELECT count(*) AS n FROM anti_cheat").first("n")).toBe(110);
});
