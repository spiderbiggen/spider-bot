use crate::background_tasks::{DiscordApi, start_cache_trim, start_gif_updater};
use crate::cache::{GifCacheReader, GifCacheWriter};
use crate::consts::GIF_COUNT;
use crate::interactions::CommandError;
use crate::interactions::gifs::GifError;
use anyhow::Context;
use db::{BotDatabase, DatabaseConnection};
use dotenv::dotenv;
use games::GamesClient;
use klipy::models::{ContentFilter, Format};
use klipy::{Config, Klipy};
use poise::CreateReply;
use popular_games::PopularGames;
use serenity::all::{Client, ClientBuilder, GatewayIntents, Http as DiscordHttp, Token};
use std::env;
use std::sync::Arc;
use tracing_subscriber::prelude::*;

mod background_tasks;
mod cache;
mod consts;
mod context;
mod interactions;
mod popular_games;
mod util;

pub(crate) const BASE_GIF_CONFIG: Config = Config::new()
    .content_filter(ContentFilter::Low)
    .format_filter(&[Format::Webp, Format::Gif])
    .locale("nl")
    .per_page(GIF_COUNT);

#[derive(Debug, Clone)]
pub(crate) struct SpiderBot {
    pub(crate) gif_cache: GifCacheReader,
    pub(crate) gif_cache_writer: GifCacheWriter,
    pub(crate) klipy: Klipy<'static>,
    pub(crate) popular_games: PopularGames,
    pub(crate) games: Option<GamesClient>,
    pub(crate) database: BotDatabase,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let (discord_token, klipy_token, anime_url) = initialize()?;
    let (bot, database) =
        create_application_resources(klipy_token, games_client_from_env()).await?;
    start_background_tasks(&bot)?;
    let mut client = create_discord_client(discord_token, bot).await?;

    if let Some(anime_url) = anime_url {
        DiscordApi::from(&client).publish_anime_updates(database, anime_url);
    }

    let shutdown = client.shard_manager.get_shutdown_trigger();

    tokio::spawn(async move {
        tokio::signal::ctrl_c()
            .await
            .expect("Could not register ctrl+c handler");
        shutdown();
    });

    // start listening for events by starting a single shard
    client.start().await?;

    Ok(())
}

fn initialize() -> anyhow::Result<(Token, &'static str, Option<&'static str>)> {
    let _ = dotenv();
    tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::from_default_env())
        .with(tracing_subscriber::fmt::layer())
        .init();

    let discord_token = Token::from_env("DISCORD_TOKEN")?;
    let klipy_token: &str = env::var("KLIPY_TOKEN")?.leak();

    let anime_url: Option<&'static str> = match resolve_env("ANIME_URL") {
        Ok(anime_url) => Some(anime_url.leak()),
        Err(error) => {
            tracing::warn!("Failed to resolve ANIME_URL: {error}");
            None
        }
    };

    Ok((discord_token, klipy_token, anime_url))
}

/// Reads `GAMES_URL`, the base URL of the games service, like `http://host:8000`.
/// Without it the bot only suggests the games it knows itself.
fn games_client_from_env() -> Option<GamesClient> {
    let Ok(value) = env::var("GAMES_URL") else {
        tracing::warn!("GAMES_URL is not set, only built-in games are suggested");
        return None;
    };
    let url = match url::Url::parse(&value) {
        Ok(url) if matches!(url.scheme(), "http" | "https") => url,
        Ok(_) => {
            tracing::warn!("GAMES_URL must start with http:// or https://");
            return None;
        }
        Err(error) => {
            tracing::warn!("GAMES_URL is not a valid URL: {error}");
            return None;
        }
    };
    GamesClient::new(url)
        .inspect_err(|error| tracing::warn!("Failed to create the games client: {error}"))
        .ok()
}

async fn create_application_resources(
    klipy_token: &'static str,
    games: Option<GamesClient>,
) -> anyhow::Result<(SpiderBot, BotDatabase)> {
    let database = db::connect(env!("CARGO_PKG_NAME")).await?;
    database.migrate().await?;

    let (gif_cache, gif_cache_writer) = cache::create_gif_cache();
    let bot = SpiderBot {
        gif_cache,
        gif_cache_writer: gif_cache_writer.clone(),
        klipy: Klipy::with_config(klipy_token, None, Some(BASE_GIF_CONFIG)),
        popular_games: PopularGames::default(),
        games,
        database: database.clone(),
    };

    Ok((bot, database))
}

fn start_background_tasks(bot: &SpiderBot) -> anyhow::Result<()> {
    start_gif_updater(
        bot.klipy.clone(),
        bot.gif_cache_writer.clone(),
        bot.games.clone(),
        bot.popular_games.clone(),
    )?;
    start_cache_trim(bot.gif_cache_writer.clone());
    Ok(())
}

async fn create_discord_client(discord_token: Token, bot: SpiderBot) -> anyhow::Result<Client> {
    let http = Arc::new(DiscordHttp::new(discord_token.clone()));
    let app_info = http
        .get_current_application_info()
        .await
        .context("Failed to get current application info")?;
    http.set_application_id(app_info.id);

    let framework = poise::Framework::new(poise::FrameworkOptions {
        commands: vec![
            interactions::version(),
            interactions::gifs::hurry(),
            interactions::gifs::morbin(),
            interactions::gifs::play(),
            interactions::gifs::sleep(),
            interactions::true_coin::coin(),
        ],
        on_error: |error| Box::pin(async move { on_error(error).await }),
        ..Default::default()
    });
    poise::builtins::register_globally(&http, &framework.options().commands)
        .await
        .inspect_err(|error| tracing::error!("Failed to register commands globally: {error}"))
        .context("Failed to register commands globally")?;
    let intents = GatewayIntents::non_privileged();
    let client = ClientBuilder::new_with_http(discord_token, http, intents)
        .framework(Box::new(framework))
        .data(Arc::new(bot))
        .await?;
    Ok(client)
}

fn resolve_env(key: &str) -> anyhow::Result<String> {
    use envmnt::{ExpandOptions, ExpansionType};
    let key = env::var(key)?;
    let options = ExpandOptions {
        expansion_type: Some(ExpansionType::All),
        default_to_empty: true,
    };
    Ok(envmnt::expand(&key, Some(options)))
}

async fn on_error(error: poise::FrameworkError<'_, SpiderBot, CommandError>) {
    let err = match error {
        poise::FrameworkError::Command { ctx, error, .. } => {
            let error_message = match error {
                CommandError::GifError(
                    GifError::NoGifs
                    | GifError::RestrictedQuery(_)
                    | GifError::UnknownGame
                    | GifError::GamesUnavailable,
                ) => error.to_string(),
                _ => "Internal error".to_string(),
            };
            tracing::error!("An error occurred in a command: {error}");
            let msg = CreateReply::default()
                .ephemeral(true)
                .content(error_message);
            ctx.send(msg).await.err()
        }
        error => poise::builtins::on_error(error).await.err(),
    };
    if let Some(err) = err {
        tracing::error!("Error while handling error: {err}");
    }
}
