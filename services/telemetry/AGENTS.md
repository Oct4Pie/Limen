# services/telemetry

The anonymous session-summary service: a Cloudflare Worker (Hono) with a D1
database managed by Drizzle. It accepts the app's opt-in session summaries
and problem notes, keeps per-game totals, and serves the public community
compatibility data and the private dashboard.

- Privacy is the contract. The service stores no caller address, user agent
  or cookie. An address is only a transient rate-limiter key and the input of
  a keyed sender tag that changes daily (`src/abuse.ts`). Don't add logging,
  columns or fields that could identify a person or a machine.
- `src/validate.ts` mirrors the app's upload types in
  `crates/limen-app/src/telemetry.rs` and rejects unknown fields. Change both
  sides together, bump the schema version when the format changes, and update
  the shared fixtures in `test/fixtures/`, which tests on both sides read.
- Public totals appear only once a game has enough sessions from enough
  different senders (`src/community.ts`). Keep that floor, and keep the
  matching sentence in `docs/USER_GUIDE.md` true.
- Schema changes go through `npm run db:generate`, which writes a new numbered
  migration in `migrations/`. Never edit a migration that has been applied;
  add another one.
- Install dependencies with `./install-locked`, which runs only the install
  scripts allowed in `package.json`; don't run it in a shell that holds deploy
  credentials. Keep dependency versions pinned.
- `npm run deploy` and `npm run db:migrate` change the live service. Run
  them only when you are asked to deploy.

Checks: `npm run check` (types, generated bindings and the Drizzle schema) and
`npm test`.
