# AGENTS.md

Guidance for AI coding agents working in this repo. See `README.md` for the overview, commands, anime subscriptions and configuration.

## Commands

Use the Rust toolchain pinned in `rust-toolchain.toml` (rustup installs it automatically) and run from the repository root:

```sh
cargo fmt --all
cargo clippy --locked --all-targets --workspace -- -D warnings   # CI fails on any warning
cargo test --locked --workspace --all-targets --no-fail-fast
cargo test --locked --workspace --doc --no-fail-fast             # --all-targets skips doctests
```

CI (`.github/workflows/ci.yml`) runs these, with `cargo fmt --all -- --check` for formatting, and runs the tests on both x86_64 and arm64 Linux. It also builds the static musl targets that releases ship, for both architectures. Run all four commands above before finishing a code change, and focused tests while iterating:

```sh
cargo test --locked -p spider-bot embed_tests::movie_has_no_numbering_or_description
cargo test --locked -p otaku batch_with_tmdb_episodes
```

The argument filters by test name. The root `spider-bot` package has only a binary target. Building and testing need no database, tokens or running services, as long as sqlx uses its offline cache (see "Database").

### Running locally

`cargo run --locked` needs:

- `DISCORD_TOKEN` and `KLIPY_TOKEN`.
- A running Postgres, configured with `PGHOST`, `PGPORT`, `PGUSER`, `PGPASSWORD` and `PGDATABASE`. The bot connects without a URL, so it doesn't read `DATABASE_URL`. It applies migrations on startup.
- Optionally `ANIME_URL`, the base URL of the anime service. `envmnt` expands `$VAR`, `${VAR}` and `%VAR%` in it and replaces undefined ones with nothing, even where such text was meant to be part of the URL. If it's unset, the bot sends no anime notifications and logs a warning, which the default log level hides. An empty value doesn't turn notifications off.
- Optionally `RUST_LOG`; only errors are logged by default.

The bot loads `.env` on startup. It also **registers its slash commands globally** on every start, replacing those of the Discord application that owns the token. Use a separate development application, never the deployed bot's token.

## Layout

- Cargo workspace: the root crate `spider-bot` is the bot. `db/` is Postgres access, `domain/` the shared types, `games/` the games service client, `klipy/` the GIF API client and `otaku/` the anime service client.
- `src/main.rs` builds the shared `SpiderBot` data, starts the background tasks and registers commands. A new top-level command goes under `src/interactions/` **and** in the `commands` list in `main.rs`. `src/context.rs` has the traits that give command code access to the shared data.
- Command errors are collected in `CommandError`. `on_error` in `main.rs` shows the user the message only for `GifError::NoGifs` and `GifError::RestrictedQuery`; other command errors become "Internal error".
- **GIF cache:** `src/cache.rs` splits it into a reader and a writer. Writes are queued to a single task, so they aren't visible immediately and are dropped (with a warning) if the queue is full. `src/background_tasks.rs` refreshes the cache at startup and every 6 hours, and trims expired entries hourly. `/hurry`, `/morbin`, `/sleep` and `/play` without a game only read the cache (apart from `/sleep`'s occasional fixed URL), so a new cached query must be added to `refresh_global_gif_cache` in `src/interactions/gifs.rs`. `/play` with a game fetches on a cache miss.
- **`/play` games:** `src/interactions/gifs/play.rs` suggests built-in games (`GAME_OVERRIDES`: names, aliases and curated Klipy queries) and the popular list, and searches the games service for series and games once something is typed. A name is suggested once: a series and a game that share it behave the same, so users aren't told which a suggestion is. Search results keep the service's order; only a built-in name or alias typed in full goes before them. `src/popular_games.rs` holds the list, which `src/background_tasks.rs` refreshes before the GIF refresh, every 6 hours. An empty answer never replaces the list. `GAMES_URL` is the service's base URL; it is optional and the bot must keep working without it, as well as when the service is down: search has a 1.5 second timeout, because Discord allows about 3 seconds. `fold` and `MatchQuality` only match and order the local lists.
- **Picked suggestions:** search results have values like `collection:314` or `game:7` (ids of the two overlap). Users can type anything, so `resolve` looks the id up and only uses the service's name, and `/play` defers first. `GET /v1/games/{id}` also returns adult games that listings hide, so a name the profanity filter refuses is only accepted if a listing by name contains that id. Typed text skips the filter only when it is the exact name of a built-in or popular game. Suggestions are at most 25, with labels and values of at most 100 characters. Keep the `games` client to the fields the bot uses; the service's responses have more. Decide on its errors by status, as not all have a body.
- **Anime notifications:** `otaku/src/lib.rs` reads the service's server-sent events, skips releases without a 1080p download, looks up subscribed channels in the database and sends the result over a channel. `src/background_tasks.rs` turns it into a Discord embed and enforces Discord's size limits.
- The wire format (`otaku/src/dto.rs`) is separate from the `domain/` types. `show` and `tmdb` are optional extras: a malformed value is dropped without failing the message. TMDB numbering can change between reads, so never use it to identify a release.
- Seasonal `/sleep` GIFs are in `src/interactions/gifs/sleep.rs`, using the date ranges from `src/util.rs`. `day_of_month!` takes the day first, then the month. A `DateRange` can't wrap past the end of the year.
- **True Coin:** `/coin` and its subcommands are in `src/interactions/true_coin.rs`, with balances stored per guild. In `db/src/lib.rs`, most balance operations are free functions generic over `Executor`, which the trait methods delegate to, so `transfer_user_balance` can reuse them inside a transaction.
- `serenity` and `poise` are git dependencies on unreleased branches (`next` and `serenity-next`), pinned by `Cargo.lock`. Published docs may not match, so check APIs against the locked source.

## Conventions

- The workspace lints forbid `unsafe`, deny Clippy's `all` group, warn on `pedantic`, and allow `missing_panics_doc`, `missing_errors_doc`, `module_name_repetitions` and `single_match_else`. New crates need `[lints] workspace = true`. Don't weaken lints, skip tests or suppress failures to make a change pass.
- Add or update tests for behavior changes, including invalid-input and edge cases. Tests live in `#[cfg(test)]` modules next to the code. Keep them independent of Discord, Klipy, Postgres and the external network; the `otaku` tests use a local TCP server.
- Avoid `unwrap` and `expect` outside `main` and tests. Propagate errors instead.
- Prefer iterators over manual loops, unless the iterator chain becomes hard to read.
- Write doc comments (`///`) on public items. Keep inline comments for non-obvious "why".
- Use `tracing` (`#[instrument]`, `info!`, etc.), not `println!`. `db/build.rs` uses `println!` because that's how build scripts talk to Cargo.
- Dates and times use `jiff`, not `chrono`. Discord embeds need serenity's `Timestamp`; convert where the embed is built.
- Never print, hard-code or commit secrets, and don't print `.env` values. `KLIPY_TOKEN` is part of the request URL, and `reqwest::Error` includes that URL when displayed. `klipy::Error` strips it when converting from `reqwest::Error`, and `Klipy`'s `Debug` output leaves the key out. Keep it that way: convert with `?` or `From` instead of building `Error::Request` directly, and never log Klipy request URLs.
- Keep `README.md` current when setup or behavior changes, and keep this file current when structure, workflows or conventions change.
- Avoid unrelated formatting or refactoring in the same change.
- The toolchain is pinned in `rust-toolchain.toml`, and CI and release builds install that version. Renovate bumps it in its own PR, which is where new clippy lints should be fixed. `Local.Dockerfile` pins the Rust version separately, so keep the two in step. Don't switch CI back to floating `stable`.
- `.cargo/config.toml` increases the stack size for Windows MSVC builds.
- `CLAUDE.md` only contains `@AGENTS.md` so Claude Code loads this file. Keep the guidance here, not there.

## Database

- SQL lives in `db/queries/` (including `balance/`), is used through `sqlx::query_file!` (or `query_file_scalar!`) and is checked at compile time. Migrations are in `db/migrations/` and run on startup.
- Never edit an existing migration; add a new one with a later timestamp prefix.
- After changing a query, or a migration that affects one, refresh the offline cache and commit the changes in `db/.sqlx/`. CI has no database and relies on that cache. You need a Postgres with the migrations applied, and a `sqlx-cli` compatible with the `sqlx` version in `Cargo.lock`. With `DATABASE_URL` pointing at that database, run `cargo sqlx prepare` **from `db/`**. Don't use `--workspace`: it writes to a root `.sqlx/`, while the macros look in `db/.sqlx/` first.
- The sqlx macros also read `DATABASE_URL` from a `.env` in `db/` or the repository root. When `DATABASE_URL` is set, they check against that database instead of the cache, so building then needs it to be reachable. Set `SQLX_OFFLINE=true` to build from the cache, as CI does without a database.
- Discord IDs are `u64`. `user_balance` stores them as `BIGINT`, converted with casts marked `#[expect]` for the cast lints. `anime_has_subscriptions` stores them as `TEXT`, which is parsed on read.
- The `db` crate has no tests. The compile-time check doesn't cover behavior such as which rows a query matches.
- Nothing in this repo writes `anime_has_subscriptions`. A subscription's `substring` column is an `ILIKE` pattern matched against the whole release title, so matching part of a title needs wildcards. The query first compares `partition_key` with `SUBSTRING(title, 0, 8)`, the title's first 7 characters. That comparison is case-sensitive, and `partition_key` must be set to `SUBSTRING(substring, 0, 8)` on insert, so the start of the pattern has to match the title literally.

## Git

- Commit messages follow Conventional Commits (`feat:`, `fix:`, `chore(deps):`).
- `master` requires CI status checks by job name. Renaming a CI job means updating the branch protection settings too.
- Pin GitHub Actions to a commit SHA, with the version in a trailing comment.
- Dependency bumps come from Renovate. Don't hand-edit `Cargo.lock` beyond what cargo produces.
- Releases start by pushing a `v*.*.*` tag (`.github/workflows/release.yml`). Past releases first bumped the version in `Cargo.toml` and `Cargo.lock` in a `chore(release): vX.Y.Z` commit. The workflow first runs all of `ci.yml`, then builds static amd64 and arm64 binaries, pushes an image to GHCR and, once that succeeds, creates the GitHub release with generated notes. For a tag without `-`, it then triggers a Portainer redeploy, so **pushing such a tag deploys**. Don't tag or create releases unless asked.
