use tracing_subscriber::{prelude::*, EnvFilter};

pub fn setup_logging() {
    let fmt_layer = tracing_subscriber::fmt::layer().compact();
    let env_layer = EnvFilter::try_from_default_env()
        .or_else(|_| EnvFilter::try_new("info"))
        .unwrap();
    tracing_subscriber::registry()
        .with(env_layer)
        .with(fmt_layer)
        .init();
}
