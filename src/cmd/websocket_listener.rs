use std::{
    error::Error,
    fmt::Display,
    sync::mpsc::{Receiver, TryRecvError},
    time::{Duration, SystemTime},
};

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tracing::{debug, error, info};
use tungstenite::{stream::MaybeTlsStream, WebSocket};

use crate::{client::Client as ApiClient, config::Config, messages::Messages, Result};

const READ_INTERVAL: u64 = 5000;

const IDENTIFY_OS: &str = std::env::consts::OS;
const IDENTIFY_BROWSER: &str = "Misuzu";
const IDENTIFY_DEVICE: &str = "Potato";
const IDENTIFY_INTENTS: u64 = 1 << 10;

#[derive(Serialize)]
struct OutgoingEvent<T> {
    op: u8,
    d: T,
}

#[derive(Deserialize)]
struct IncomingEvent<T> {
    op: u8,
    d: T,
    s: Option<u64>,
    t: Option<String>,
}

#[derive(Deserialize)]
struct HelloEventData {
    heartbeat_interval: u64,
}

#[derive(Serialize)]
struct IdentifyEventData {
    token: String,
    properties: IdentifyEventDataProperties,
    intents: u64,
}

#[derive(Serialize)]
struct IdentifyEventDataProperties {
    os: String,
    browser: String,
    device: String,
}

#[derive(Deserialize)]
struct MessageReactionEvent {
    guild_id: String,
    channel_id: String,
    message_id: String,
    user_id: String,
}

struct Client<S> {
    cfg: Config,
    messages: Messages,
    api_client: ApiClient,
    websocket: WebSocket<S>,
    heartbeat_deadline: SystemTime,
    heartbeat_interval: Duration,
    sequence: Option<u64>,
}

#[derive(Debug)]
enum ClientError {
    Json(serde_json::Error),
    WebSocket(tungstenite::Error),
    Other(Box<dyn Error>),
}

impl Error for ClientError {}

impl Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Json(e) => e.fmt(f),
            ClientError::WebSocket(e) => e.fmt(f),
            ClientError::Other(e) => e.fmt(f),
        }
    }
}

type ClientResult<T = ()> = Result<T, ClientError>;

impl<S> Client<S>
where
    S: std::io::Read + std::io::Write,
{
    fn setup(
        cfg: Config,
        messages: Messages,
        api_client: ApiClient,
        websocket: WebSocket<S>,
    ) -> Result<Self> {
        let mut client = Client {
            cfg,
            messages,
            api_client,
            websocket,
            heartbeat_deadline: SystemTime::now(),
            heartbeat_interval: Duration::default(),
            sequence: None,
        };
        // Setup heartbeat interval
        client.setup_heartbeat()?;
        // Send identify with intents
        client.send_identify()?;
        Ok(client)
    }

    fn setup_heartbeat(&mut self) -> Result {
        let event_data: HelloEventData = self.receive()?;
        let heartbeat_interval = Duration::from_millis(event_data.heartbeat_interval);
        self.heartbeat_interval = heartbeat_interval;
        debug!(
            "Configured heartbeat interval is {}s",
            heartbeat_interval.as_secs_f64()
        );

        let heartbeat_jittered =
            Duration::from_secs_f64(heartbeat_interval.as_secs_f64() * fastrand::f64());
        self.heartbeat_deadline = SystemTime::now() + heartbeat_jittered;
        debug!(
            "Jittered heartbeat interval is {}s",
            heartbeat_jittered.as_secs_f64()
        );

        Ok(())
    }

    fn run_once(&mut self) -> ClientResult {
        if SystemTime::now() >= self.heartbeat_deadline {
            self.send_heartbeat()?;
        }
        match self.receive_event() {
            Ok(event) => match event.op {
                0 if event.t.is_some() => self
                    .handle_event(event.t.unwrap(), event.d)
                    .map_err(ClientError::Other),
                1 => self.send_heartbeat(),
                _ => Ok(()),
            },
            Err(error) => match error {
                ClientError::WebSocket(wse) => match wse {
                    // TODO: Be more specific about the IO error kind for timeouts
                    tungstenite::Error::Io(_) => Ok(()),
                    _ => Err(ClientError::WebSocket(wse)),
                },
                _ => Err(error),
            },
        }
    }

    fn handle_event(&mut self, name: String, value: serde_json::Value) -> Result {
        debug!(message = "Received event", event = name);
        match name.as_str() {
            "MESSAGE_REACTION_ADD" => {
                let event: MessageReactionEvent = serde_json::from_value(value)?;
                if !self.check_message(&event) {
                    return Ok(());
                }
                let user_id = &event.user_id;
                self.api_client.add_member_to_role(user_id)?;
                info!(message = "Added user to role", user_id = user_id);
                Ok(())
            }
            "MESSAGE_REACTION_REMOVE" => {
                let event: MessageReactionEvent = serde_json::from_value(value)?;
                if !self.check_message(&event) {
                    return Ok(());
                }
                let user_id = &event.user_id;
                self.api_client.remove_member_from_role(user_id)?;
                info!(message = "Removed user from role", user_id = user_id);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn check_message(&self, event: &MessageReactionEvent) -> bool {
        if self.cfg.guild_id != event.guild_id {
            return false;
        }
        if let Some(message_id) = self.messages.get(&event.channel_id) {
            return message_id == &event.message_id;
        }
        return false;
    }

    fn send_heartbeat(&mut self) -> ClientResult {
        debug!("Sending heartbeat");
        self.send(1, self.sequence)?;
        self.websocket.read().map_err(ClientError::WebSocket)?;
        self.heartbeat_deadline = SystemTime::now() + self.heartbeat_interval;
        Ok(())
    }

    fn send_identify(&mut self) -> ClientResult {
        self.send(
            2,
            IdentifyEventData {
                token: self.cfg.token.clone(),
                properties: IdentifyEventDataProperties {
                    os: IDENTIFY_OS.to_string(),
                    browser: IDENTIFY_BROWSER.to_string(),
                    device: IDENTIFY_DEVICE.to_string(),
                },
                intents: IDENTIFY_INTENTS,
            },
        )?;
        self.websocket.read().map_err(ClientError::WebSocket)?;
        Ok(())
    }

    fn send<T: Serialize>(&mut self, op: u8, d: T) -> ClientResult {
        let event = OutgoingEvent { op, d };
        let json = serde_json::to_string(&event).map_err(ClientError::Json)?;
        let msg = tungstenite::Message::Text(json.into());
        self.websocket.write(msg).map_err(ClientError::WebSocket)?;
        self.websocket.flush().map_err(ClientError::WebSocket)?;
        Ok(())
    }

    fn receive<T: DeserializeOwned>(&mut self) -> ClientResult<T> {
        let event = self.receive_event()?;
        Ok(event.d)
    }

    fn receive_event<T: DeserializeOwned>(&mut self) -> ClientResult<IncomingEvent<T>> {
        let text = self
            .websocket
            .read()
            .map_err(ClientError::WebSocket)?
            .into_text()
            .map_err(ClientError::WebSocket)?;
        match serde_json::from_str::<IncomingEvent<T>>(text.as_str()) {
            Ok(event) => {
                if let Some(seq) = event.s {
                    self.sequence = Some(seq);
                }
                Ok(event)
            }
            Err(e) => {
                error!(message = "Parsing JSON failed", payload = text.as_str());
                Err(ClientError::Json(e))
            }
        }
    }
}

pub fn run(cfg: Config, messages: Messages, rx: Receiver<()>) -> Result<()> {
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .unwrap();

    let api_client = ApiClient::new(cfg.clone())?;
    let gateway_url = api_client.get_gateway_url()?;
    let (websocket, _) = tungstenite::connect(gateway_url)?;
    let mut client = Client::setup(cfg, messages, api_client, websocket)?;
    info!("Discord gateway WebSocket connection established");

    // Set read timeout
    let read_interval = Some(Duration::from_millis(READ_INTERVAL));
    match client.websocket.get_ref() {
        MaybeTlsStream::Plain(s) => s.set_read_timeout(read_interval)?,
        MaybeTlsStream::Rustls(s) => s.get_ref().set_read_timeout(read_interval)?,
        _ => (),
    }

    loop {
        let terminated = match rx.try_recv() {
            Ok(_) => true,
            Err(TryRecvError::Disconnected) => true,
            Err(TryRecvError::Empty) => false,
        };
        if terminated {
            info!("Termination signal received");
            break;
        }

        match client.run_once() {
            Ok(_) => (),
            Err(ClientError::WebSocket(e)) => {
                error!("WebSocket error: {e}");
                return Err(Box::new(e));
            }
            Err(e) => error!("Error: {e}"),
        }
    }
    Ok(())
}
