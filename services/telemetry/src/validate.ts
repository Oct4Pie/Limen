// Strict mirror of limen-app's UploadEvent (crates/limen-app/src/telemetry.rs).
// Unknown fields are rejected, as serde's deny_unknown_fields does in the app.
// test/fixtures/upload-event-full.json is checked against both sides.

export type Json = null | boolean | number | string | Json[] | { [key: string]: Json };
type Obj = { [key: string]: Json };

export const OUTCOMES = [
  "clean-exit", "game-crash", "launch-failure", "hang", "renderer-failure",
  "compile-worker-crash", "out-of-memory", "vm-failure", "interrupted",
] as const;
export type Outcome = (typeof OUTCOMES)[number];

const FRAME_SOURCES = ["venus-queue-present-call", "neptune-wsi-present-call", "game-present"];
const WAIT_REASONS = [
  "ready", "compute", "meta", "occlusion-precise", "occlusion-boolean", "pipeline-statistics",
  "xfb", "bounded-timeout", "skip-disabled", "target-not-repeated", "skip-pending",
  "other-caller", "unknown",
];
const TIMING = ["samples", "total_us", "p50_us", "p95_us", "p99_us", "maximum_us",
  "one_percent_low_fps", "point_one_percent_low_fps", "hitch_count"];
const PERFORMANCE_TIMINGS = ["game_frame_times", "present_call_durations", "present_to_display",
  "compile_conversion", "compile_metal_build"];
const PERFORMANCE_COUNTERS = ["present_calls", "present_successes", "present_errors",
  "frames_presented", "frames_shown", "time_to_first_frame_ms", "pipeline_creations",
  "pipeline_cache_hits", "pipeline_cache_misses", "msl_fallbacks"];
const EVENT_FIELDS = ["schema_version", "event_id", "steam_app_id", "duration_seconds", "outcome",
  "outcomes", "app_version", "runtime_version", "requested_route", "actual_route", "lean",
  "graphics_pipeline_library", "compiler", "compiler_policy", "windows_exception", "performance"];
const OPTIONAL_EVENT_FIELDS = new Set(["compiler", "compiler_policy"]);
const COMPILE_COUNTS = ["msc", "msl", "meta_msl", "failed", "worker_fallback",
  "transform_feedback_fallback", "unsupported_fallback", "other_fallback"];
const POLICY_REQUIRED = ["compiler", "workers", "lean", "maximize_compilation"];
const POLICY_OPTIONAL_BOOLS = ["flexible_pipelines", "warm_workers", "prune_emulation",
  "observed_emulation", "compile_qos", "query_audit", "compute_at_load",
  "faster_shader_preparation"];
const MAX_U64 = Number.MAX_SAFE_INTEGER; // JSON numbers past 2^53 lose precision anyway.

export class Invalid extends Error {}

function fail(message: string): never {
  throw new Invalid(message);
}

function object(value: Json | undefined, what: string): Obj {
  if (value === null || typeof value !== "object" || Array.isArray(value)) fail(`${what} must be an object`);
  return value;
}

function keys(value: Obj, required: string[], optional: string[], what: string) {
  for (const key of Object.keys(value)) {
    if (!required.includes(key) && !optional.includes(key)) fail(`unknown ${what} field ${key}`);
  }
  for (const key of required) if (!(key in value)) fail(`missing ${what} field ${key}`);
}

function integer(value: Json | undefined, low = 0, high = MAX_U64): number {
  if (typeof value !== "number" || !Number.isInteger(value) || value < low || value > high) {
    fail("invalid integer");
  }
  return value;
}

function bool(value: Json | undefined): boolean {
  if (typeof value !== "boolean") fail("invalid flag");
  return value;
}

function optional<T>(value: Json | undefined, check: (v: Json) => T): T | null {
  return value === null || value === undefined ? null : check(value);
}

// A route or profile ID from the graphics catalogue: short lowercase words.
function routeId(value: Json): string {
  if (typeof value !== "string" || !/^[a-z0-9][a-z0-9-]{0,63}$/.test(value)) fail("invalid route");
  return value;
}

function version(value: Json): string {
  if (typeof value !== "string" || !/^[A-Za-z0-9._+-]{1,96}$/.test(value)) fail("invalid version");
  return value;
}

function timing(value: Json) {
  const t = object(value, "timing");
  keys(t, TIMING, [], "timing");
  for (const key of TIMING) {
    if (key.endsWith("_fps")) {
      const rate = t[key];
      if (typeof rate !== "number" || !Number.isFinite(rate) || rate < 0 || rate > 1_000_000) fail("invalid rate");
    } else integer(t[key]);
  }
  const [p50, p95, p99, max] = ["p50_us", "p95_us", "p99_us", "maximum_us"].map((k) => t[k] as number);
  if (!(p50 <= p95 && p95 <= p99 && p99 <= max)) fail("unordered timing quantiles");
  if ((t.hitch_count as number) > (t.samples as number)) fail("invalid hitch count");
  return { samples: t.samples as number, p50_us: p50 };
}

function compileCounts(value: Json) {
  const c = object(value, "compiler");
  keys(c, COMPILE_COUNTS, ["first_use_waits", "first_uses_ready"], "compiler");
  for (const key of COMPILE_COUNTS) integer(c[key]);
  if ("first_uses_ready" in c) integer(c.first_uses_ready);
  if ("first_use_waits" in c) {
    const waits = object(c.first_use_waits, "first_use_waits");
    for (const [reason, counts] of Object.entries(waits)) {
      if (!WAIT_REASONS.includes(reason)) fail("invalid wait reason");
      const w = object(counts, "wait counts");
      const fields = ["count", "total_ns", "max_ns", "over_50_ms", "over_100_ms"];
      keys(w, fields, [], "wait counts");
      for (const key of fields) integer(w[key]);
    }
  }
}

export interface ColdDraws { mode: string; wait_ms: number; repeated_targets_only: boolean; skip_occlusion: boolean }
export interface Policy {
  background_shader_mode: string | null;
  faster_shader_preparation: boolean | null;
  compute_at_load: boolean | null;
  cold_draws: ColdDraws | null;
}

function policy(value: Json): Policy {
  const p = object(value, "compiler_policy");
  keys(p, POLICY_REQUIRED, [...POLICY_OPTIONAL_BOOLS, "pipeline_futures", "metal_tasks",
    "background_shader_mode", "cold_draws"], "compiler_policy");
  if (p.compiler !== "msc" && p.compiler !== "msl") fail("invalid compiler");
  integer(p.workers, 0, 255);
  bool(p.lean);
  bool(p.maximize_compilation);
  for (const key of POLICY_OPTIONAL_BOOLS) if (key in p) bool(p[key]);
  if ("pipeline_futures" in p) {
    const f = object(p.pipeline_futures, "pipeline_futures");
    keys(f, ["enabled", "threads", "promote", "dedupe"], ["guest_creation"], "pipeline_futures");
    bool(f.enabled); integer(f.threads, 0, 255); bool(f.promote); bool(f.dedupe);
    if ("guest_creation" in f && !["sync", "upstream-async", "tracked"].includes(f.guest_creation as string)) {
      fail("invalid guest creation");
    }
  }
  if ("metal_tasks" in p) {
    const m = object(p.metal_tasks, "metal_tasks");
    keys(m, ["asynchronous", "inflight"], [], "metal_tasks");
    bool(m.asynchronous); integer(m.inflight, 0, 255);
  }
  let background: string | null = null;
  if ("background_shader_mode" in p) {
    if (!["off", "on", "auto"].includes(p.background_shader_mode as string)) fail("invalid background mode");
    background = p.background_shader_mode as string;
  }
  let cold: ColdDraws | null = null;
  if ("cold_draws" in p) {
    const c = object(p.cold_draws, "cold_draws");
    // ColdDrawPolicy uses serde(default): every field may be omitted.
    keys(c, [], ["mode", "wait_ms", "repeated_targets_only", "skip_occlusion"], "cold_draws");
    const mode = c.mode ?? "off";
    if (!["off", "skip-until-ready", "bounded"].includes(mode as string)) fail("invalid cold draw mode");
    cold = {
      mode: mode as string,
      wait_ms: c.wait_ms === undefined ? 10 : integer(c.wait_ms, 0, 255),
      repeated_targets_only: c.repeated_targets_only === undefined ? false : bool(c.repeated_targets_only),
      skip_occlusion: c.skip_occlusion === undefined ? false : bool(c.skip_occlusion),
    };
  }
  return {
    background_shader_mode: background,
    faster_shader_preparation: "faster_shader_preparation" in p ? (p.faster_shader_preparation as boolean) : null,
    compute_at_load: "compute_at_load" in p ? (p.compute_at_load as boolean) : null,
    cold_draws: cold,
  };
}

/** The anonymous facts the service keeps about one game session. */
export interface Session {
  event_id: string;
  app_id: number;
  duration_seconds: number;
  outcome: Outcome;
  outcomes: Outcome[];
  app_version: string | null;
  runtime_version: string | null;
  requested_route: string | null;
  actual_route: string | null;
  policy: Policy | null;
  windows_exception: string | null;
  frame_source: string | null;
  frame_p50_us: number | null;
  first_frame_ms: number | null;
}

export function validateEvent(value: Json): Session {
  const e = object(value, "event");
  keys(e, EVENT_FIELDS.filter((k) => !OPTIONAL_EVENT_FIELDS.has(k)), [...OPTIONAL_EVENT_FIELDS], "event");
  integer(e.schema_version, 1, 1);
  const id = e.event_id;
  if (typeof id !== "string" || !/^[0-9a-fA-F]{32,64}$/.test(id)) fail("invalid event ID");
  const appId = integer(e.steam_app_id, 1, 0xffffffff);
  if (appId === 480) fail("Spacewar and unknown titles stay on the Mac");
  const duration = integer(e.duration_seconds, 0, 31 * 24 * 3600);
  const outcomes = e.outcomes;
  if (!Array.isArray(outcomes) || outcomes.length < 1 || outcomes.length > OUTCOMES.length
      || new Set(outcomes).size !== outcomes.length
      || outcomes.some((o) => !OUTCOMES.includes(o as Outcome)) || outcomes[0] !== e.outcome) {
    fail("invalid outcome");
  }
  const exception = optional(e.windows_exception, (v) => {
    if (typeof v !== "string" || !/^[0-9a-fA-F]{8}$/.test(v)) fail("invalid exception code");
    return v.toLowerCase();
  });
  if (e.lean !== null) bool(e.lean);
  if (e.graphics_pipeline_library !== null) bool(e.graphics_pipeline_library);
  if (e.compiler !== undefined && e.compiler !== null) compileCounts(e.compiler);
  const perf = object(e.performance, "performance");
  keys(perf, [...PERFORMANCE_TIMINGS, ...PERFORMANCE_COUNTERS, "frame_time_source"], [], "performance");
  let frames: { samples: number; p50_us: number } | null = null;
  for (const key of PERFORMANCE_TIMINGS) {
    const t = optional(perf[key], timing);
    if (key === "game_frame_times") frames = t;
  }
  for (const key of PERFORMANCE_COUNTERS) optional(perf[key], (v) => integer(v));
  const source = optional(perf.frame_time_source, (v) => {
    if (!FRAME_SOURCES.includes(v as string)) fail("invalid frame time source");
    return v as string;
  });
  return {
    event_id: id.toLowerCase(),
    app_id: appId,
    duration_seconds: duration,
    outcome: e.outcome as Outcome,
    outcomes: outcomes as Outcome[],
    app_version: optional(e.app_version, version),
    runtime_version: optional(e.runtime_version, version),
    requested_route: optional(e.requested_route, routeId),
    actual_route: optional(e.actual_route, routeId),
    policy: optional(e.compiler_policy ?? null, policy),
    windows_exception: exception,
    frame_source: source,
    frame_p50_us: frames && frames.samples > 0 && frames.p50_us > 0 ? frames.p50_us : null,
    first_frame_ms: optional(perf.time_to_first_frame_ms, (v) => integer(v)),
  };
}

export function validateBatch(value: Json): Session[] {
  const body = object(value, "body");
  keys(body, ["schema_version", "events"], [], "body");
  integer(body.schema_version, 1, 1);
  if (!Array.isArray(body.events) || body.events.length < 1 || body.events.length > 32) {
    fail("a batch holds 1 to 32 events");
  }
  return body.events.map(validateEvent);
}
