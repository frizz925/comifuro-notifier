use std::{
    collections::{HashMap, HashSet},
    env,
    fmt::Display,
    fs::File,
    io::{BufRead, BufReader, BufWriter, Write},
    process::ExitCode,
    thread::sleep,
    time::Duration,
};

use reqwest::{
    header::{HeaderMap, ACCEPT, AUTHORIZATION, CONTENT_TYPE},
    IntoUrl,
};
use serde::{Deserialize, Serialize};
use tracing::{error, info, span, warn, Level};
use tracing_subscriber::{prelude::*, EnvFilter};
use urlencoding::encode;

macro_rules! build_url {
    ($($arg:tt)*) => {
        build_url(format_args!($($arg)*))
    };
}

type Error = Box<dyn std::error::Error>;
type Result<T> = std::result::Result<T, Error>;

const DISCORD_API_BASE_URL: &str = "https://discord.com/api/v10";
const CHANNELS_FILE: &str = "channels.txt";

const TEMPLATE_MENTION_ROLE: &str = "<@&ROLE_ID>";

const MESSAGE_ROLE_REACTION: &str = r#"
Hi, I'm BOT_NAME and I'm here to help you getting notified when EVENT_NAME circle registration page is available.

React to this message if you want to be assigned to the TEMPLATE_MENTION_ROLE role which will be notified when the registration page is up.
"#;
const MESSAGE_PAGE_NOTIFICATION: &str = "EVENT_NAME circle registration page is now accessible!";

#[derive(Serialize)]
struct CreateMessage {
    content: String,
}

#[derive(Deserialize)]
struct User {
    id: String,
}

#[derive(Deserialize)]
struct Member {
    user: Option<User>,
    roles: Vec<String>,
}

#[derive(Deserialize)]
struct Emoji {
    id: Option<String>,
    name: Option<String>,
}

impl Display for Emoji {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(id) = self.id.as_deref() {
            if let Some(name) = self.name.as_deref() {
                let encoded_name = encode(name);
                write!(f, "{encoded_name}:{id}")
            } else {
                write!(f, ":{id}")
            }
        } else {
            let name = self.name.as_deref().unwrap();
            let encoded_name = encode(name);
            f.write_str(&encoded_name)
        }
    }
}

#[derive(Deserialize)]
struct Reaction {
    emoji: Emoji,
}

#[derive(Deserialize)]
struct Message {
    id: String,
    channel_id: String,
    reactions: Option<Vec<Reaction>>,
}

struct Client {
    http: reqwest::blocking::Client,
    bot_name: String,
    event_name: String,
    guild_id: String,
    role_id: String,
    channel_id: String,
    message_id: Option<String>,
}

impl Client {
    fn new() -> Result<Self> {
        let bot_name = env::var("BOT_NAME")?;
        let event_name = env::var("EVENT_NAME")?;
        let token = env::var("DISCORD_TOKEN")?;
        let guild_id = env::var("GUILD_ID")?;
        let role_id = env::var("ROLE_ID")?;
        let channel_id = env::var("CHANNEL_ID")?;

        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, format!("Bot {token}").parse()?);
        headers.insert(CONTENT_TYPE, "application/json".parse()?);
        headers.insert(ACCEPT, "application/json".parse()?);

        let http = reqwest::blocking::Client::builder()
            .default_headers(headers)
            .build()?;

        Ok(Self {
            http,
            bot_name,
            event_name,
            guild_id,
            role_id,
            channel_id,
            message_id: None,
        })
    }

    fn maybe_notify_role(&mut self) -> Result<()> {
        let mut messages = HashMap::new();
        if std::fs::exists(CHANNELS_FILE)? {
            let file = File::open(CHANNELS_FILE)?;
            let reader = BufReader::new(file);
            for result in reader.lines() {
                let (channel_id, message_id) = result?
                    .split_once(" ")
                    .map(|(a, b)| (a.to_owned(), b.to_owned()))
                    .unwrap();
                messages.insert(channel_id, message_id);
            }
        }

        if let Some(message_id) = messages.get(&self.channel_id) {
            self.message_id = Some(message_id.clone());
            return Ok(());
        }

        let message = MESSAGE_ROLE_REACTION
            .replace("TEMPLATE_MENTION_ROLE", TEMPLATE_MENTION_ROLE)
            .replace("BOT_NAME", &self.bot_name)
            .replace("EVENT_NAME", &self.event_name)
            .replace("ROLE_ID", &self.role_id);
        let message_id = self.send_message(message)?;
        messages.insert(self.channel_id.clone(), message_id.clone());
        self.message_id = Some(message_id);

        let file = File::create(CHANNELS_FILE)?;
        let mut writer = BufWriter::new(file);
        for (channel_id, message_id) in messages {
            writeln!(&mut writer, "{channel_id} {message_id}")?;
        }

        Ok(())
    }

    fn maybe_update_role(&self) -> Result<()> {
        let message_id = if let Some(message_id) = self.message_id.as_deref() {
            message_id
        } else {
            return Ok(());
        };
        let message_path = format!("/channels/{}/messages/{}", self.channel_id, message_id);

        let message: Message = {
            let url = build_url(&message_path);
            let res = self.http.get(url).send()?.error_for_status()?;
            serde_json::from_reader(res)?
        };
        if message.channel_id != self.channel_id {
            warn!(
                message = "Registered reaction message has different channel id",
                expected_channel_id = self.channel_id,
                actual_channel_id = message.channel_id
            );
            return Ok(());
        }

        let reactions = message.reactions.unwrap_or_default();
        let mut reaction_users = HashSet::new();
        for reaction in reactions {
            let users: Vec<User> = {
                let emoji_id = reaction.emoji.to_string();
                let url = build_url!("{message_path}/reactions/{emoji_id}");
                let res = self.http.get(url).send()?.error_for_status()?;
                serde_json::from_reader(res)?
            };
            for user in users {
                reaction_users.insert(user.id);
            }
        }

        let members_path = format!("/guilds/{}/members", self.guild_id);
        let mut role_users = HashSet::new();
        let members: Vec<Member> = {
            let url = build_url!("{members_path}?limit=1000");
            let res = self.http.get(url).send()?.error_for_status()?;
            serde_json::from_reader(res)?
        };
        for member in members {
            if !member.roles.contains(&self.role_id) {
                continue;
            }
            if let Some(user) = member.user {
                role_users.insert(user.id);
            }
        }

        let create_member_role_url = |user_id: &str| {
            build_url!(
                "/guilds/{}/members/{user_id}/roles/{}",
                self.guild_id,
                self.role_id
            )
        };

        // Add users to role
        for user_id in reaction_users.difference(&role_users) {
            let url = create_member_role_url(user_id);
            self.http.put(url).send()?.error_for_status()?;
        }

        // Remove users from role
        for user_id in role_users.difference(&reaction_users) {
            let url = create_member_role_url(user_id);
            self.http.delete(url).send()?.error_for_status()?;
        }

        Ok(())
    }

    fn dispatch_notification<T: IntoUrl>(&self, url: T) -> Result<()> {
        let message = [
            TEMPLATE_MENTION_ROLE
                .replace("ROLE_ID", &self.role_id)
                .as_str(),
            MESSAGE_PAGE_NOTIFICATION
                .replace("EVENT_NAME", &self.event_name)
                .as_str(),
            url.as_str(),
        ]
        .join("\n");
        self.send_message(message)?;
        Ok(())
    }

    fn send_message(&self, content: String) -> Result<String> {
        let url = build_url!("/channels/{}/messages", self.channel_id);
        let body = CreateMessage { content };
        let res = self
            .http
            .post(url)
            .body(serde_json::to_string(&body)?)
            .send()?
            .error_for_status()?;
        let message: Message = serde_json::from_reader(res)?;
        Ok(message.id)
    }
}

fn main() -> ExitCode {
    dotenv::dotenv().ok();
    let fmt_layer = tracing_subscriber::fmt::layer().compact();
    let env_layer = EnvFilter::try_from_default_env()
        .or_else(|_| EnvFilter::try_new("info"))
        .unwrap();
    tracing_subscriber::registry()
        .with(env_layer)
        .with(fmt_layer)
        .init();

    if let Err(e) = run() {
        error!(message = "Run error", error = e);
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn run() -> Result<()> {
    let mut client = Client::new()?;
    client.maybe_notify_role()?;
    client.maybe_update_role()?;

    let page_url = env::var("PAGE_URL")?;
    let sleep_duration = {
        let interval = env::var("CHECK_INTERVAL_MS")?;
        Duration::from_millis(interval.parse()?)
    };
    let sample_count: usize = env::var("SAMPLE_COUNT")?.parse()?;
    let sample_duration = {
        let interval = env::var("SAMPLE_INTERVAL_MS")?;
        Duration::from_millis(interval.parse()?)
    };

    let _span = span!(Level::INFO, "page_span", page_url).entered();
    loop {
        info!(
            message = "Checking if page is up",
            sample_count = sample_count,
            sample_interval_ms = sample_duration.as_millis()
        );
        if check_page(&page_url, sample_count, sample_duration)? {
            break;
        }
        info!(
            message = "Page is still inaccessible. Sleeping...",
            sleep_ms = sleep_duration.as_millis()
        );
        sleep(sleep_duration);
        client.maybe_update_role()?;
    }
    info!("Page is up!");

    client.dispatch_notification(page_url)
}

fn check_page<T: IntoUrl + Copy>(url: T, count: usize, duration: Duration) -> Result<bool> {
    let mut success = 0;
    for n in 0..count {
        let response = reqwest::blocking::get(url)?;
        if response.status().as_u16() < 400 {
            success += 1;
        }
        if n + 1 < count {
            sleep(duration);
        }
    }
    let success_rate = (success as f32) / (count as f32);
    info!(
        message = "Page sampling result",
        success_count = success,
        success_rate = success_rate
    );
    Ok(success_rate > 0.5)
}

fn build_url<P: ToString>(path: P) -> String {
    let path_string = path.to_string();
    let clean_path = path_string.strip_prefix('/').unwrap_or(&path_string);
    format!("{DISCORD_API_BASE_URL}/{clean_path}")
}
