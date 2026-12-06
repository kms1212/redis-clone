mod client;
mod command;
mod connection;
mod db;
mod error;
mod float;
mod integer;
mod reply;
mod resp;
mod store;
mod value;

use std::{env, net::IpAddr};

use tokio::net::TcpListener;

use crate::{connection::handle_connection, db::Db, error::Error, resp::Limits};

struct Config {
    bind: IpAddr,
    port: u16,
    limits: Limits,
}

impl Config {
    fn from_args() -> Result<Self, Error> {
        let mut config = Self {
            bind: IpAddr::from([127, 0, 0, 1]),
            port: 6380,
            limits: Limits {
                message_bytes: 1_048_576,
                header_bytes: 64,
            },
        };

        let mut args = env::args().skip(1);
        while let Some(option) = args.next() {
            let value = args
                .next()
                .ok_or_else(|| Error::InvalidArgument(format!("{option} needs a value")))?;
            let invalid = || Error::InvalidArgument(format!("{option}: invalid value '{value}'"));
            match option.as_str() {
                "--bind" => config.bind = value.parse().map_err(|_| invalid())?,
                "--port" => config.port = value.parse().map_err(|_| invalid())?,
                "--max-message-bytes" => {
                    config.limits.message_bytes = value.parse().map_err(|_| invalid())?;
                }
                "--max-header-bytes" => {
                    config.limits.header_bytes = value.parse().map_err(|_| invalid())?;
                }
                _ => return Err(Error::InvalidArgument(format!("unknown option {option}"))),
            }
        }

        if config.limits.header_bytes == 0 {
            return Err(Error::InvalidArgument(
                "--max-header-bytes must be at least 1".to_string(),
            ));
        }
        Ok(config)
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Error> {
    let config = Config::from_args()?;
    let listener = TcpListener::bind((config.bind, config.port)).await?;
    let db = Db::start();

    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(connection) => connection,
            Err(error) => {
                eprintln!("failed to accept connection: {error}");
                continue;
            }
        };

        let limits = config.limits;
        let db = db.clone();
        tokio::spawn(async move {
            if let Err(error) = handle_connection(stream, limits, db).await {
                eprintln!("{peer} disconnected: {error}");
            }
        });
    }
}
