use std::error::Error;

pub mod client;
pub mod cmd;
pub mod config;
pub mod logging;
pub mod messages;

pub const DISCORD_API_BASE_URL: &str = "https://discord.com/api/v10";
pub const DISCORD_BOT_USER_AGENT: &str = "DiscordBot (https://discord.misuzu.dev/, 0.1.0)";

pub type DynError = Box<dyn Error>;
pub type Result<T = (), E = DynError> = std::result::Result<T, E>;
