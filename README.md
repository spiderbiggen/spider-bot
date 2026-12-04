# spider-bot

A Discord bot for the "Turtle Force" server. It posts GIFs from [Klipy](https://klipy.com), keeps a per-server play-money balance called True Coin, and can notify channels about new anime releases that it receives from an anime service. It stores data in PostgreSQL.

## Commands

All commands are slash commands, registered globally each time the bot starts. `[brackets]` marks an optional argument.

| Command                        | Description                                                                    |
|--------------------------------|--------------------------------------------------------------------------------|
| `/play [user] [game]`          | Invites a user, or `@here`, to play a game, with a GIF                         |
| `/hurry [user]`                | Tells a user, or `@here`, to hurry up, with a GIF                              |
| `/morbin`                      | Posts a "Morbin time" GIF                                                      |
| `/sleep`                       | Posts a good night GIF                                                         |
| `/version`                     | Shows the bot's name and version                                               |
| `/coin balance`                | Shows your balance, only to you. Your first use starts you with 500 coins      |
| `/coin transfer member amount` | Sends 1 to 1000 coins to another member                                        |
| `/coin leaderboard`            | Shows up to 10 of the highest balances in the server                           |
| `/coin set member amount`      | Sets a member's balance, to at most 999,999,999 (restricted, see below)        |
| `/coin update member amount`   | Adds or removes up to 500 coins; the amount can't be 0 (restricted, see below) |

The bot needs no privileged gateway intents. Invite it with the `bot` and `applications.commands` scopes, and let it send messages and embed links in the channels where it is used or sends notifications.

## GIFs

`/play` and `/hurry` reply with a message and then post the GIF separately, with its notification suppressed. `/morbin` and `/sleep` reply with the GIF link. A user you name in `/play` or `/hurry` is pinged. Without one, the message says `@here` but doesn't notify anyone.

`/play` suggests up to 25 games and series, such as all Pokémon games, as you type. Only their names are shown. With nothing typed, the built-in games are listed, followed by the most popular multiplayer games.

Once you type, the games service is searched, ignoring case and accents, and the suggestions are:

1. A built-in game of which you typed a name or alias in full, such as `lol`.
2. The search results, in the service's order. A series usually comes above its own games.
3. Other built-in and popular games that match, if there is room.

The built-in games are Apex Legends, Battlefield, Call of Duty (also `cod` and `warzone`), Chivalry 2, Halo Infinite, League of Legends (`lol`), Lethal Company, Overwatch 2 (`ow`), Phasmophobia, Rimworld and Sid Meier's Civilization VII. A name is suggested only once, even when a series and a game share it.

Without a service, or when it doesn't answer within 1.5 seconds, only built-in games whose name or alias starts with what you typed and popular games whose name contains it are suggested. The ones that match best come first.

A picked series or game is looked up in the service when the command runs, and the command fails if that isn't possible.

You can also enter any other game. Typed text that isn't the exact name of a built-in or popular game goes through a profanity filter and is rejected if it fails. A game picked from the search results is accepted even if the filter dislikes its name, as long as the service lists it, which it doesn't do for adult games.

The popular games come from the games service, a mirror of IGDB's games (its `GET /v1/games` with `sort_by=popularity&multiplayer=true`). The bot fetches the 100 most popular when it starts and every 6 hours. It keeps the old list if a refresh fails or returns nothing, and has no list until the first fetch succeeds. The GIFs of the first 25 are cached with the built-in games.

`/sleep` picks from a seasonal collection from October 1 to 31 (Halloween) and from April 2 to 6 (Easter), using UTC dates. These Easter dates are fixed and don't follow the calendar's Easter. In any season, each use has a 1 in 150 chance of posting a particular frog GIF.

Searches use Klipy's `low` content filter and the `nl` locale, and ask for up to 25 results. Results are cached in memory:

- The bot fills the cache for the built-in searches when it starts, and refreshes it every 6 hours, at 00:00, 06:00, 12:00 and 18:00 UTC. A seasonal collection is also fetched from the day before its season starts.
- `/play` with a game that isn't cached searches Klipy right away.
- The built-in games and the 25 most popular games are cached ahead of time.
- Cached results expire after 24 hours, and expired ones are removed hourly. The cache is empty after a restart, so a command can answer "no gifs found" until the first refresh reaches its search.

## True Coin

Balances are stored in the database and are separate for each server. The `/coin` commands only work in a server.

- Both people in a transfer need a balance already, which `/coin balance` creates. You can't send coins to yourself or to a bot, or send more than your balance.
- `/coin set` and `/coin update` are for server administrators and the owners of the bot's Discord application (for a team-owned application, this includes its admins and developers).
- If `/coin update` targets a member without a balance, they start from 500 plus the change.
- The leaderboard takes the 10 highest stored balances, then leaves out bots and anyone who can't be found in the server, so it can show fewer than 10.

## Anime notifications

Notifications are on when `ANIME_URL` is set to the base URL of the anime service. The bot reads Server-Sent Events from `<ANIME_URL>/v1/downloads/updates` and handles events named `download`. It doesn't poll Nyaa or call TMDB itself: release, show and episode details all come from the service.

For each event that includes a 1080p download, the bot sends an embed to every channel subscribed to the release title. The embed contains:

- The show name (or the release title, if the service sent no show) and the episode, batch or movie label. TMDB season and episode numbers replace the release's own when the service sends them for that kind of release.
- A field for each download, up to Discord's limit of 25, with its resolution and its torrent and comments links.
- When available: the episode name, a season or show poster, a backdrop image, and the show's other names.

If the connection drops or can't be made, the bot keeps reconnecting, with a delay of at most 30 seconds between failed attempts. It also reconnects when the stream is silent for 45 seconds. It doesn't ask for missed events, so releases announced while it is disconnected aren't fetched later. It doesn't remember what it has sent either: if the service sends a release again, so does the bot.

### Subscriptions

There are no commands for managing subscriptions. Add them to the `anime_has_subscriptions` table directly, with one row per channel and pattern:

```sql
INSERT INTO anime_has_subscriptions (guild_id, channel_id, substring, partition_key)
VALUES ('<server id>', '<channel id>', 'Sousou no Frieren%', SUBSTRING('Sousou no Frieren%', 0, 8));
```

Despite its name, `substring` is a SQL `ILIKE` pattern that has to match the **whole release title**, as the service sends it. `%` matches any text and `_` any single character. Without them, only that exact title matches.

`partition_key` narrows the search. It must be set to `SUBSTRING(<pattern>, 0, 8)`, which is the pattern's first 7 characters, and it is compared with the title's first 7 characters. As a result:

- Those characters must match the title exactly, **including case**. The rest of the pattern ignores case.
- They can't use wildcards. A pattern with a wildcard needs at least 7 literal characters before it, spaces included: `Sousou %` can match, but `Sousou%` and `%Frieren%` never do.

IDs must be non-zero numbers. If any row that matches a title has an invalid ID, no channel is notified about that release. Matching rows aren't deduplicated, so a channel with two matching patterns is notified twice. To unsubscribe, delete the row.

## Running

You need:

- Rust, in the version pinned in `rust-toolchain.toml` (rustup installs it automatically).
- PostgreSQL. The database must already exist; the bot applies its migrations on startup, so its user needs permission to change the schema.
- A Discord application with a bot token, and a Klipy API key.
- For notifications only, a running anime service.
- Optionally, the games service, for the games `/play` suggests.

> [!WARNING]
> On every start the bot replaces the global slash commands of the application that owns `DISCORD_TOKEN`. For local development, use a separate application, not the one the deployed bot uses.

For a local database, you can use Docker:

```sh
docker run --rm -d --name spider-bot-db -e POSTGRES_PASSWORD=postgres -p 127.0.0.1:5432:5432 postgres:18
```

Set `PGHOST=localhost`, `PGUSER=postgres`, `PGPASSWORD=postgres` and `PGDATABASE=postgres` for it, along with `DISCORD_TOKEN` and `KLIPY_TOKEN`. Then run:

```sh
cargo run --locked
```

Stop the bot with Ctrl+C.

### Building with sqlx

sqlx checks queries at compile time. No database is needed to build or test: with `DATABASE_URL` unset, it uses the offline cache in `db/.sqlx/`.

If `DATABASE_URL` is set, in the environment or in a `.env` file in `db/` or the repository root, the build checks the queries against that database instead. Set `SQLX_OFFLINE=true` to use the cache anyway. `SQLX_OFFLINE_DIR` names a cache directory to search before the others. `DATABASE_URL` only affects the build; the running bot doesn't read it.

After changing a query, or a migration that affects one, refresh the cache and commit it. Use a `sqlx-cli` compatible with the `sqlx` version in `Cargo.lock`, and a database that has the migrations applied. With `DATABASE_URL` set to it, run `cargo sqlx prepare` from `db/`. Don't add `--workspace`: that writes the cache to the repository root, while the build looks in `db/.sqlx/` first.

### Configuration

The bot reads environment variables. At startup it also loads the nearest `.env` file, searching the working directory and then its parents. Variables that are already set take precedence over the file.

| Key           | Required | Default | Description                                                                     |
|---------------|----------|---------|---------------------------------------------------------------------------------|
| DISCORD_TOKEN | Yes      |         | Discord bot token                                                               |
| KLIPY_TOKEN   | Yes      |         | Klipy API key                                                                   |
| GAMES_URL     | No       |         | Base URL of the games service, like `http://host:8000`, for the games `/play` suggests. The bot adds the API paths, such as `/v1/games`, itself. It must start with `http://` or `https://`. If it is unset or invalid, the bot only suggests its built-in games, and logs a warning that the default log level hides |
| ANIME_URL     | No       |         | Base URL of the anime service; leave it unset (not empty) to turn notifications off. `$VAR`, `${VAR}` and `%VAR%` are expanded, see below |
| RUST_LOG      | No       | `error` | Log filter, for example `info`                                                  |

`ANIME_URL` can refer to other variables. Use the `${VAR}` form. Undefined references become empty, and this also applies to any other text that looks like `$VAR` or `%VAR%`.

**With the default, only errors are logged.** A bot that is running normally usually logs nothing, and the warning that notifications are off because `ANIME_URL` is unset is hidden too. Use `RUST_LOG=info` to see connection, cache and notification messages.

Database connection settings. None is required by the bot, but the defaults must match your server:

| Key           | Default                                       | Description                                  |
|---------------|-----------------------------------------------|----------------------------------------------|
| PGHOST        | A local Unix socket if found, else `localhost` | Database host or Unix socket directory      |
| PGHOSTADDR    |                                               | Database IP address                          |
| PGPORT        | `5432`                                        | Database port                                |
| PGUSER        | Operating system user name                    | Database user                                |
| PGPASSWORD    | From the password file, if it has a match     | Database password                            |
| PGPASSFILE    |                                               | Password file to try before the standard one (`~/.pgpass`, or `%APPDATA%\postgresql\pgpass.conf` on Windows) |
| PGDATABASE    | Chosen by the server, normally the user name  | Database name                                |
| PGSSLMODE     | `prefer`                                      | TLS mode                                     |
| PGSSLROOTCERT |                                               | Root certificate used to verify the server   |
| PGSSLCERT     |                                               | Client certificate                           |
| PGSSLKEY      |                                               | Client certificate key                       |
| PGOPTIONS     |                                               | Extra server options for the connection      |

`PGAPPNAME` has no effect, because the bot always connects with the application name `spider-bot`.

Optional settings read by the libraries the bot uses:

| Key                                | Default                | Description                                                      |
|------------------------------------|------------------------|------------------------------------------------------------------|
| HTTP_PROXY, HTTPS_PROXY, ALL_PROXY |                        | Proxy for HTTP requests (lowercase names work too). The Discord gateway and database connections don't use it |
| NO_PROXY                           |                        | Hosts that bypass the proxy                                      |
| SSL_CERT_FILE, SSL_CERT_DIR        | System certificates    | Replaces the trusted certificates for the Discord gateway and, on Linux, for HTTPS requests |
| RUST_BACKTRACE, RUST_LIB_BACKTRACE |                        | Set to `1` to include a backtrace when startup fails with an error. `RUST_LIB_BACKTRACE` takes precedence for errors |
| NO_COLOR                           |                        | Set to any non-empty value to turn off colored logs              |
| TOKIO_WORKER_THREADS               | Number of CPU cores    | Number of async worker threads                                   |

### Releases

Pushing a `v*.*.*` tag runs the `Release` workflow, which:

- Runs all the CI checks first. If any fail, nothing is built or published.
- Builds static musl binaries for amd64 and arm64.
- Publishes a Docker image for both to `ghcr.io/spiderbiggen/spider-bot`, tagged with the version and `sha-<short commit hash>`. Stable versions also get the major.minor tag and `latest`, plus a major tag from `v1` onwards.
- Creates a GitHub release with a generated changelog, once the image has been pushed. It is marked as a pre-release if the tag contains `-`, such as `v1.2.3-rc.1`. The binaries aren't attached to it.
- **Deploys stable tags** (those without `-`): after the image is published, it triggers a Portainer redeploy by POSTing to the webhook in the `PORTAINER_WEBHOOK_URL` repository secret.

The workflow doesn't compare the tag with the version in `Cargo.toml`, which is what `/version` reports. Bump it there and in `Cargo.lock`, commit as `chore(release): vX.Y.Z`, and then tag that commit.

A new version applies its database migrations as soon as it starts, so take any backup before pushing the tag.

## Layout

The root crate is the bot itself: commands, the GIF cache, background tasks and notification embeds. `db/` holds database access, queries and migrations, `domain/` the shared types, `games/` the games service client, `klipy/` the Klipy API client and `otaku/` the anime service client. See `AGENTS.md` for details.
