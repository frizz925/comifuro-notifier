use std::{collections::HashSet, error::Error, fmt::Display};

use reqwest::header::{HeaderMap, ACCEPT, AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use serde::{Deserialize, Serialize};

use crate::{config::Config, DISCORD_API_BASE_URL, DISCORD_BOT_USER_AGENT};

macro_rules! build_url {
    ($($args:tt)*) => { build_url(format_args!($($args)*)) }
}

type Result<T = (), E = Box<dyn Error>> = std::result::Result<T, E>;

#[derive(Deserialize)]
struct GatewayApiResult {
    url: String,
}

#[derive(Deserialize)]
pub struct User {
    pub id: String,
}

#[derive(Deserialize)]
pub struct Member {
    pub user: Option<User>,
    pub roles: HashSet<String>,
}

#[derive(Deserialize)]
pub struct Emoji {
    pub id: Option<String>,
    pub name: Option<String>,
}

impl Display for Emoji {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(id) = self.id.as_deref() {
            if let Some(name) = self.name.as_deref() {
                let encoded_name = urlencoding::encode(name);
                write!(f, "{encoded_name}:{id}")
            } else {
                write!(f, ":{id}")
            }
        } else {
            let name = self.name.as_deref().unwrap();
            let encoded_name = urlencoding::encode(name);
            f.write_str(&encoded_name)
        }
    }
}

#[derive(Deserialize)]
pub struct Reaction {
    pub emoji: Emoji,
}

#[derive(Deserialize)]
pub struct Message {
    pub id: String,
    pub channel_id: String,
    pub reactions: Option<Vec<Reaction>>,
}

#[derive(Serialize)]
struct CreateMessage {
    content: String,
}

#[derive(Clone)]
pub struct Client {
    cfg: Config,
    http: reqwest::blocking::Client,
}

impl Client {
    pub fn new(cfg: Config) -> Result<Self> {
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, format!("Bot {}", &cfg.token).parse()?);
        headers.insert(USER_AGENT, DISCORD_BOT_USER_AGENT.parse()?);
        headers.insert(CONTENT_TYPE, "application/json".parse()?);
        headers.insert(ACCEPT, "application/json".parse()?);

        let http = reqwest::blocking::Client::builder()
            .default_headers(headers)
            .build()?;

        Ok(Self { cfg, http })
    }

    pub fn get_gateway_url(&self) -> Result<String> {
        let url = build_url("/gateway/bot");
        let response = self.http.get(url).send()?.error_for_status()?;
        let result: GatewayApiResult = serde_json::from_reader(response)?;
        Ok(result.url)
    }

    pub fn get_guild_members(&self) -> Result<Vec<Member>> {
        let url = build_url!("/guilds/{}/members?limit=1000", self.cfg.guild_id);
        let res = self.http.get(url).send()?.error_for_status()?;
        let members = serde_json::from_reader(res)?;
        Ok(members)
    }

    pub fn add_member_to_role(&self, user_id: &str) -> Result<()> {
        self.http
            .put(self.build_member_role_url(user_id))
            .send()?
            .error_for_status()?;
        Ok(())
    }

    pub fn remove_member_from_role(&self, user_id: &str) -> Result<()> {
        self.http
            .delete(self.build_member_role_url(user_id))
            .send()?
            .error_for_status()?;
        Ok(())
    }

    pub fn get_message(&self, message_id: &str) -> Result<Message> {
        let url = build_url(self.build_message_path(message_id));
        let res = self.http.get(url).send()?.error_for_status()?;
        let message = serde_json::from_reader(res)?;
        Ok(message)
    }

    pub fn get_message_reaction_users(
        &self,
        message_id: &str,
        emoji_id: &str,
    ) -> Result<Vec<User>> {
        let url = build_url!(
            "{}/reactions/{}",
            self.build_message_path(message_id),
            emoji_id
        );
        let res = self.http.get(url).send()?.error_for_status()?;
        let users = serde_json::from_reader(res)?;
        Ok(users)
    }

    pub fn send_message<S: ToString>(&self, content: S) -> Result<String> {
        let url = build_url!("{}/messages", self.build_channel_path());
        let body = CreateMessage {
            content: content.to_string(),
        };
        let res = self
            .http
            .post(url)
            .body(serde_json::to_string(&body)?)
            .send()?
            .error_for_status()?;
        let message: Message = serde_json::from_reader(res)?;
        Ok(message.id)
    }

    fn build_channel_path(&self) -> String {
        format!("/channels/{}", self.cfg.channel_id)
    }

    fn build_message_path(&self, message_id: &str) -> String {
        format!("{}/messages/{}", self.build_channel_path(), message_id)
    }

    fn build_member_role_url(&self, user_id: &str) -> String {
        build_url!(
            "/guilds/{}/members/{user_id}/roles/{}",
            self.cfg.guild_id,
            self.cfg.role_id
        )
    }
}

fn build_url<P: ToString>(path: P) -> String {
    let path_string = path.to_string();
    let clean_path = path_string.strip_prefix('/').unwrap_or(&path_string);
    format!("{DISCORD_API_BASE_URL}/{clean_path}")
}
