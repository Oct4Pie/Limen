import type { Session } from "./validate";

export const FPS_COLUMNS = ["fps_under_20", "fps_20_30", "fps_30_45", "fps_45_60", "fps_60_90", "fps_90_up"] as const;
const FPS_LIMITS = [20, 30, 45, 60, 90];
/** A session "worked" when it ended normally after at least two minutes of play. */
export const WORKED_SECONDS = 120;

export function dayNumber(ms: number): number {
  return Math.floor(ms / 86_400_000);
}

export function fpsColumn(p50Us: number | null): string {
  if (p50Us === null) return "fps_unknown";
  const fps = 1_000_000 / p50Us;
  const index = FPS_LIMITS.findIndex((limit) => fps < limit);
  return FPS_COLUMNS[index === -1 ? FPS_COLUMNS.length - 1 : index];
}

export function outcomeColumn(session: Session): string {
  switch (session.outcome) {
    case "clean-exit": return "clean_exit";
    case "game-crash": return "game_crash";
    case "launch-failure": return "launch_failure";
    case "hang": return "hang";
    case "renderer-failure": return "renderer_failure";
    case "interrupted": return "interrupted";
    default: return "other_failure";
  }
}

export function worked(session: Session): boolean {
  return session.outcome === "clean-exit" && session.outcomes.length === 1
    && session.duration_seconds >= WORKED_SECONDS;
}

/** The choices a player can make for one game, in a stable order. */
export function settings(session: Session): string {
  const p = session.policy;
  return JSON.stringify({
    route: session.requested_route,
    faster_shader_preparation: p?.faster_shader_preparation ?? null,
    background_shader_mode: p?.background_shader_mode ?? null,
    compute_at_load: p?.compute_at_load ?? null,
    cold_draws: p?.cold_draws
      ? [p.cold_draws.mode, p.cold_draws.wait_ms, p.cold_draws.repeated_targets_only, p.cold_draws.skip_occlusion]
      : null,
  });
}

export async function configId(text: string): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return [...new Uint8Array(digest).slice(0, 8)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

/**
 * One transaction per session. The event ID insert decides whether the totals
 * change: each later statement only applies when the one before it changed a
 * row (`changes()`), so a retried upload is counted once.
 */
export async function sessionStatements(db: D1Database, session: Session, day: number): Promise<D1PreparedStatement[]> {
  const text = settings(session);
  const id = await configId(text);
  const outcome = outcomeColumn(session);
  const fps = fpsColumn(session.frame_p50_us);
  const statements = [
    db.prepare("INSERT OR IGNORE INTO configs (config_id, route, settings) VALUES (?, ?, ?)")
      .bind(id, session.requested_route, text),
    db.prepare("INSERT OR IGNORE INTO seen_events (event_id, day) VALUES (?, ?)").bind(session.event_id, day),
    db.prepare(
      `INSERT INTO daily_stats (day, app_id, config_id, runtime_version, sessions, worked, ${outcome}, played_seconds, ${fps})
       SELECT ?, ?, ?, ?, 1, ?, 1, ?, 1 WHERE changes() = 1
       ON CONFLICT (day, app_id, config_id, runtime_version) DO UPDATE SET
         sessions = sessions + 1, worked = worked + excluded.worked,
         ${outcome} = ${outcome} + 1, played_seconds = played_seconds + excluded.played_seconds,
         ${fps} = ${fps} + 1`,
    ).bind(day, session.app_id, id, session.runtime_version ?? "", worked(session) ? 1 : 0, session.duration_seconds),
  ];
  if (session.windows_exception) {
    statements.push(db.prepare(
      `INSERT INTO daily_exceptions (day, app_id, exception, count)
       SELECT ?, ?, ?, 1 WHERE changes() = 1
       ON CONFLICT (day, app_id, exception) DO UPDATE SET count = count + 1`,
    ).bind(day, session.app_id, session.windows_exception));
  }
  return statements;
}
