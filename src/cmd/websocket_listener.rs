use std::{
    error::Error,
    fmt::Display,
    net::TcpStream,
    sync::mpsc::{Receiver, TryRecvError},
    time::{Duration, SystemTime},
};

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tracing::{debug, error, info, span, Level};
use tungstenite::{stream::MaybeTlsStream, WebSocket};

use crate::{client::Client as ApiClient, config::Config, messages::Messages, Result};

const READ_INTERVAL_MS: u64 = 5000;
const DEFAULT_HEARTBEAT_INTERVAL_MS: u64 = 45000;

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

#[derive(Deserialize)]
struct ReadyEventData {
    session_id: String,
    resume_gateway_url: String,
}

#[derive(Deserialize)]
struct MessageReactionEventData {
    guild_id: String,
    channel_id: String,
    message_id: String,
    user_id: String,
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

#[derive(Serialize)]
struct ResumeEventData {
    token: String,
    session_id: String,
    seq: u64,
}

struct Client {
    cfg: Config,
    messages: Messages,
    api_client: ApiClient,
    websocket: WebSocket<MaybeTlsStream<TcpStream>>,
    heartbeat_deadline: SystemTime,
    heartbeat_interval: Duration,

    sequence: Option<u64>,
    resume_url: Option<String>,
    session_id: Option<String>,
}

#[derive(Debug)]
enum ClientError {
    Json(serde_json::Error),
    WebSocket(tungstenite::Error),
    Reconnect,
    Other(Box<dyn Error>),
}

impl Error for ClientError {}

impl Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Json(e) => e.fmt(f),
            Self::WebSocket(e) => e.fmt(f),
            Self::Reconnect => write!(f, "Reconnect"),
            Self::Other(e) => e.fmt(f),
        }
    }
}

type ClientResult<T = ()> = Result<T, ClientError>;

impl Client {
    fn setup(
        cfg: Config,
        messages: Messages,
        api_client: ApiClient,
        last_client: Option<&Self>,
    ) -> Result<Self> {
        let resume_url = if let Some(c) = last_client {
            c.resume_url.clone()
        } else {
            None
        };
        let gateway_url = if let Some(resume_url) = resume_url.as_ref() {
            resume_url.to_string()
        } else {
            api_client.get_gateway_url()?
        };
        let (websocket, _) = tungstenite::connect(gateway_url)?;

        // Set read timeout
        let read_interval = Some(Duration::from_millis(READ_INTERVAL_MS));
        match websocket.get_ref() {
            MaybeTlsStream::Plain(s) => s.set_read_timeout(read_interval)?,
            MaybeTlsStream::Rustls(s) => s.get_ref().set_read_timeout(read_interval)?,
            _ => (),
        }

        let mut client = if let Some(c) = last_client {
            Client {
                cfg,
                messages,
                api_client,
                websocket,
                heartbeat_deadline: SystemTime::now() + c.heartbeat_interval,
                heartbeat_interval: c.heartbeat_interval,

                sequence: c.sequence,
                resume_url: c.resume_url.clone(),
                session_id: c.session_id.clone(),
            }
        } else {
            let heartbeat_interval = Duration::from_millis(DEFAULT_HEARTBEAT_INTERVAL_MS);
            Client {
                cfg,
                messages,
                api_client,
                websocket,
                heartbeat_deadline: SystemTime::now() + heartbeat_interval,
                heartbeat_interval,

                sequence: None,
                resume_url: None,
                session_id: None,
            }
        };

        if let (Some(sid), Some(seq)) = (client.session_id.clone(), client.sequence) {
            client.send_resume(&sid, seq)?;
        } else {
            client.send_identify()?;
        }
        Ok(client)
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
                7 => Err(ClientError::Reconnect),
                9 => Err(ClientError::Reconnect),
                10 => self.setup_heartbeat(event.d),
                _ => Ok(()),
            },
            Err(err) => match err {
                ClientError::WebSocket(e) => match e {
                    // TODO: Be more specific about the IO error kind for timeouts
                    tungstenite::Error::Io(_) => Ok(()),
                    _ => Err(ClientError::WebSocket(e)),
                },
                _ => Err(err),
            },
        }
    }

    fn setup_heartbeat(&mut self, value: serde_json::Value) -> ClientResult {
        let event_data: HelloEventData =
            serde_json::from_value(value).map_err(ClientError::Json)?;
        let heartbeat_interval = Duration::from_millis(event_data.heartbeat_interval);
        self.heartbeat_interval = heartbeat_interval;
        debug!(
            "Configured heartbeat interval is {:.2}s",
            heartbeat_interval.as_secs_f64()
        );

        let heartbeat_jittered =
            Duration::from_secs_f64(heartbeat_interval.as_secs_f64() * fastrand::f64());
        self.heartbeat_deadline = SystemTime::now() + heartbeat_jittered;
        debug!(
            "Jittered heartbeat interval is {:.2}s",
            heartbeat_jittered.as_secs_f64()
        );

        Ok(())
    }

    fn handle_event(&mut self, name: String, value: serde_json::Value) -> Result {
        let create_span = |event: &MessageReactionEventData| {
            span!(
                Level::DEBUG,
                "event_span",
                event = name,
                guild_id = event.guild_id,
                channel_id = event.channel_id,
                message_id = event.message_id,
                user_id = event.user_id,
                role_id = self.cfg.role_id
            )
            .entered()
        };
        debug!(message = "Received event", event = name);
        match name.as_str() {
            "READY" => {
                let data: ReadyEventData = serde_json::from_value(value)?;
                self.resume_url = Some(data.resume_gateway_url);
                self.session_id = Some(data.session_id);
                Ok(())
            }
            "MESSAGE_REACTION_ADD" => {
                let data: MessageReactionEventData = serde_json::from_value(value)?;
                let _span = create_span(&data);
                if !self.check_message(&data) {
                    return Ok(());
                }
                let user_id = &data.user_id;
                self.api_client.add_member_to_role(user_id)?;
                info!("Added user to role");
                Ok(())
            }
            "MESSAGE_REACTION_REMOVE" => {
                let data: MessageReactionEventData = serde_json::from_value(value)?;
                let _span = create_span(&data);
                if !self.check_message(&data) {
                    return Ok(());
                }
                let user_id = &data.user_id;
                self.api_client.remove_member_from_role(user_id)?;
                info!("Removed user from role");
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn check_message(&self, event: &MessageReactionEventData) -> bool {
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
        debug!("Sending identify");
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
        )
    }

    fn send_resume(&mut self, sid: &str, seq: u64) -> ClientResult {
        debug!("Sending resume");
        self.send(
            6,
            ResumeEventData {
                token: self.cfg.token.clone(),
                session_id: sid.to_string(),
                seq,
            },
        )
    }

    fn send<T: Serialize>(&mut self, op: u8, d: T) -> ClientResult {
        let event = OutgoingEvent { op, d };
        let json = serde_json::to_string(&event).map_err(ClientError::Json)?;
        let msg = tungstenite::Message::Text(json.into());
        self.websocket.write(msg).map_err(ClientError::WebSocket)?;
        self.websocket.flush().map_err(ClientError::WebSocket)?;
        Ok(())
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
    let mut last_client: Option<Client> = None;
    let mut running = true;
    while running {
        let mut client = Client::setup(
            cfg.clone(),
            messages.clone(),
            api_client.clone(),
            last_client.as_ref(),
        )?;
        info!("Discord gateway WebSocket connection established");

        loop {
            let _span = span!(Level::DEBUG, "loop_span", session_id = client.session_id).entered();

            let terminated = match rx.try_recv() {
                Ok(_) => true,
                Err(TryRecvError::Disconnected) => true,
                Err(TryRecvError::Empty) => false,
            };
            if terminated {
                info!("Termination signal received");
                running = false;
                break;
            }

            let closed = match client.run_once() {
                Ok(_) => false,
                Err(ClientError::WebSocket(err)) => match err {
                    tungstenite::Error::ConnectionClosed => true,
                    tungstenite::Error::AlreadyClosed => true,
                    _ => false,
                },
                Err(ClientError::Reconnect) => true,
                Err(e) => {
                    error!("Error: {e}");
                    false
                }
            };
            if closed {
                info!("Connection closed");
                break;
            }
        }
        last_client = Some(client);
    }
    Ok(())
}
