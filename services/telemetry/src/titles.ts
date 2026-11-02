import { FPS_COLUMNS } from "./aggregate";

/** Public answers cover the last 90 days. */
export const WINDOW_DAYS = 90;
const FAILURES = ["game_crash", "launch_failure", "hang", "renderer_failure", "other_failure"] as const;
const COUNTS = ["sessions", "worked", "clean_exit", ...FAILURES, "interrupted", "played_seconds", ...FPS_COLUMNS, "fps_unknown"];

type Row = Record<string, number | string | null>;

function share(part: number, whole: number): number {
  return whole > 0 ? Math.round((part / whole) * 1000) / 1000 : 0;
}

function describe(row: Row) {
  const n = (key: string) => Number(row[key] ?? 0);
  // Interrupted sessions (Limen or the Mac stopped) say nothing about the game.
  const judged = n("sessions") - n("interrupted");
  const measured = FPS_COLUMNS.reduce((sum, key) => sum + n(key), 0);
  let running = 0;
  const median = FPS_COLUMNS.find((key) => (running += n(key)) * 2 >= measured && measured > 0) ?? null;
  return {
    settings: JSON.parse(String(row.settings)),
    sessions: n("sessions"),
    worked: share(n("worked"), judged),
    failures: Object.fromEntries(FAILURES.map((key) => [key.replaceAll("_", "-"), share(n(key), judged)])),
    hours_played: Math.round(n("played_seconds") / 360) / 10,
    frame_rate: measured > 0
      ? {
          median: median?.replace("fps_", "").replaceAll("_", "-") ?? null,
          shares: Object.fromEntries(FPS_COLUMNS.map((key) => [key.replace("fps_", "").replaceAll("_", "-"), share(n(key), measured)])),
        }
      : null,
  };
}

function totals(groupBy: string): string {
  return COUNTS.map((key) => `SUM(${key}) AS ${key}`).join(", ") + ` FROM daily_stats WHERE ${groupBy}`;
}

/**
 * Popular and working settings for one game. Combinations with fewer than
 * `minimum` sessions are left out, so a single player's choices are never
 * shown, and rarely used settings don't masquerade as recommendations.
 */
export async function titleSummary(db: D1Database, appId: number, today: number, minimum: number) {
  const { results } = await db.prepare(
    `SELECT s.config_id, c.settings, ${totals("app_id = ? AND day >= ?").replace("FROM daily_stats", "FROM daily_stats s JOIN configs c USING (config_id)")}
     GROUP BY s.config_id HAVING SUM(sessions) >= ? ORDER BY SUM(sessions) DESC LIMIT 50`,
  ).bind(appId, today - WINDOW_DAYS, minimum).all<Row>();
  const configs = results.map(describe);
  const working = [...configs].filter((c) => c.worked > 0)
    .sort((a, b) => b.worked - a.worked || b.sessions - a.sessions)[0] ?? null;
  return {
    steam_app_id: appId,
    window_days: WINDOW_DAYS,
    minimum_sessions: minimum,
    sessions: configs.reduce((sum, c) => sum + c.sessions, 0),
    popular: configs[0] ?? null,
    working,
    configs,
  };
}

export async function titleList(db: D1Database, today: number, minimum: number) {
  const { results } = await db.prepare(
    `SELECT app_id, SUM(sessions) AS sessions, SUM(worked) AS worked, SUM(interrupted) AS interrupted
     FROM daily_stats WHERE day >= ? GROUP BY app_id HAVING SUM(sessions) >= ?
     ORDER BY SUM(sessions) DESC LIMIT 1000`,
  ).bind(today - WINDOW_DAYS, minimum).all<Row>();
  return {
    window_days: WINDOW_DAYS,
    minimum_sessions: minimum,
    titles: results.map((r) => ({
      steam_app_id: Number(r.app_id),
      sessions: Number(r.sessions),
      worked: share(Number(r.worked), Number(r.sessions) - Number(r.interrupted)),
    })),
  };
}

/** Everything for one game, unfiltered, for developers holding the admin token. */
export async function titleDetail(db: D1Database, appId: number, today: number) {
  const configs = await db.prepare(
    `SELECT s.config_id, s.runtime_version, c.settings, ${totals("app_id = ? AND day >= ?").replace("FROM daily_stats", "FROM daily_stats s JOIN configs c USING (config_id)")}
     GROUP BY s.config_id, s.runtime_version ORDER BY SUM(sessions) DESC`,
  ).bind(appId, today - WINDOW_DAYS).all<Row>();
  const exceptions = await db.prepare(
    `SELECT exception, SUM(count) AS count FROM daily_exceptions WHERE app_id = ? AND day >= ?
     GROUP BY exception ORDER BY SUM(count) DESC LIMIT 50`,
  ).bind(appId, today - WINDOW_DAYS).all<Row>();
  return {
    steam_app_id: appId,
    window_days: WINDOW_DAYS,
    configs: configs.results.map((row) => ({ runtime_version: row.runtime_version || null, ...describe(row) })),
    windows_exceptions: exceptions.results,
  };
}
