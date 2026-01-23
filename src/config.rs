use std::env::{var, VarError};

#[derive(Clone)]
pub struct Config {
    pub token: String,
    pub guild_id: String,
    pub role_id: String,
    pub channel_id: String,

    pub bot_name: String,
    pub event_name: String,
}

impl Config {
    pub fn load() -> Result<Self, VarError> {
        let cfg = Self {
            token: var("DISCORD_TOKEN")?,
            guild_id: var("GUILD_ID")?,
            role_id: var("ROLE_ID")?,
            channel_id: var("CHANNEL_ID")?,

            bot_name: var("BOT_NAME")?,
            event_name: var("EVENT_NAME")?,
        };
        Ok(cfg)
    }
}
