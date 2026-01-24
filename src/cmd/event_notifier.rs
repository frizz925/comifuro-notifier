use std::{
    collections::HashSet,
    env,
    sync::mpsc::{Receiver, TryRecvError},
    thread::sleep,
    time::{Duration, SystemTime},
};

use reqwest::IntoUrl;
use tracing::{debug, info, span, warn, Level};

use crate::{
    client::Client,
    config::Config,
    messages::{save_messages, Messages},
    Result,
};

const LOOP_INTERVAL_MS: u64 = 5000;

const TEMPLATE_MENTION_ROLE: &str = "<@&ROLE_ID>";
const MESSAGE_ROLE_REACTION: &str = r#"
Hi, I'm **BOT_NAME** and I'm here to help you getting notified when **EVENT_NAME** circle registration page is available.

React to this message if you want to be assigned to the TEMPLATE_MENTION_ROLE role which will be notified when the registration page is up.
"#;
const MESSAGE_PAGE_NOTIFICATION: &str =
    "**EVENT_NAME** circle registration page is now accessible!";

struct Notifier {
    cfg: Config,
    messages: Messages,
    client: Client,
    message_id: Option<String>,
}

impl Notifier {
    fn new(cfg: Config, messages: Messages, client: Client) -> Self {
        Self {
            cfg,
            messages,
            client,
            message_id: None,
        }
    }

    fn maybe_notify_role(&mut self) -> Result<()> {
        if let Some(message_id) = self.messages.get(&self.cfg.channel_id) {
            self.message_id = Some(message_id.to_owned());
            return Ok(());
        }

        let message = MESSAGE_ROLE_REACTION
            .replace("TEMPLATE_MENTION_ROLE", TEMPLATE_MENTION_ROLE)
            .replace("BOT_NAME", &self.cfg.bot_name)
            .replace("EVENT_NAME", &self.cfg.event_name)
            .replace("ROLE_ID", &self.cfg.role_id);
        let message_id = self.client.send_message(message)?;
        self.messages
            .insert(self.cfg.channel_id.clone(), message_id.clone());
        self.message_id = Some(message_id);

        save_messages(&self.messages)?;
        Ok(())
    }

    fn maybe_update_role(&self) -> Result<()> {
        let message_id = if let Some(message_id) = self.message_id.as_deref() {
            message_id
        } else {
            return Ok(());
        };

        let message = self.client.get_message(message_id)?;
        if message.channel_id != self.cfg.channel_id {
            warn!(
                message = "Registered reaction message has different channel id",
                expected_channel_id = self.cfg.channel_id,
                actual_channel_id = message.channel_id
            );
            return Ok(());
        }

        let reactions = if let Some(reactions) = message.reactions {
            reactions
        } else {
            return Ok(());
        };

        // Get the users who reacted on the message
        let mut reaction_users = HashSet::new();
        for reaction in reactions {
            let emoji_id = reaction.emoji.to_string();
            let users = self
                .client
                .get_message_reaction_users(message_id, &emoji_id)?;
            for user in users {
                reaction_users.insert(user.id);
            }
        }

        // Get the users already in the role
        let mut role_users = HashSet::new();
        for member in self.client.get_guild_members()? {
            if !member.roles.contains(&self.cfg.role_id) {
                continue;
            }
            if let Some(user) = member.user {
                role_users.insert(user.id);
            }
        }

        // Add users to the role
        for user_id in reaction_users.difference(&role_users) {
            self.client.add_member_to_role(user_id)?;
        }

        // Remove users from the role
        for user_id in role_users.difference(&reaction_users) {
            self.client.remove_member_from_role(user_id)?;
        }

        Ok(())
    }

    fn dispatch_notification<T: IntoUrl>(&self, url: T) -> Result<()> {
        let message = [
            TEMPLATE_MENTION_ROLE
                .replace("ROLE_ID", &self.cfg.role_id)
                .as_str(),
            MESSAGE_PAGE_NOTIFICATION
                .replace("EVENT_NAME", &self.cfg.event_name)
                .as_str(),
            url.as_str(),
        ]
        .join("\n");
        self.client.send_message(message)?;
        Ok(())
    }
}

pub fn run(cfg: Config, messages: Messages, rx: Receiver<()>) -> Result<()> {
    let client = Client::new(cfg.clone())?;
    let mut notifier = Notifier::new(cfg, messages, client);
    notifier.maybe_notify_role()?;
    notifier.maybe_update_role()?;

    let page_url = env::var("PAGE_URL")?;
    let check_interval = {
        let interval = env::var("CHECK_INTERVAL_MS")?;
        Duration::from_millis(interval.parse()?)
    };
    let sample_count: usize = env::var("SAMPLE_COUNT")?.parse()?;
    let sample_interval = {
        let interval = env::var("SAMPLE_INTERVAL_MS")?;
        Duration::from_millis(interval.parse()?)
    };

    let _span = span!(Level::INFO, "loop_span", url = page_url).entered();
    let loop_interval = Duration::from_millis(LOOP_INTERVAL_MS);
    let mut check_deadline = SystemTime::now();
    loop {
        let terminated = match rx.try_recv() {
            Ok(_) => true,
            Err(TryRecvError::Disconnected) => true,
            Err(TryRecvError::Empty) => false,
        };
        if terminated {
            info!("Received termination signal");
            break;
        }
        if SystemTime::now() > check_deadline {
            debug!(
                message = "Checking if page is up...",
                sample_count = sample_count,
                sample_interval_ms = sample_interval.as_millis()
            );
            let page_available = check_page(&page_url, sample_count, sample_interval)?;
            if page_available {
                info!(message = "Page is up!");
                notifier.dispatch_notification(page_url)?;
                break;
            }
            debug!(
                message = "Page is still inaccessible.",
                check_interval_ms = check_interval.as_millis()
            );
            check_deadline = SystemTime::now() + check_interval;
        }
        sleep(loop_interval);
    }
    Ok(())
}

fn check_page<T: IntoUrl + ToString + Copy>(
    url: T,
    count: usize,
    duration: Duration,
) -> Result<bool> {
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
    debug!(
        message = "Page sampling result",
        success_count = success,
        success_rate = success_rate
    );
    Ok(success_rate > 0.5)
}
