//! Fake servers for the integration tests. The RouterOS one has its own copy of the wire format, so that a mistake in the client
//! can't cancel itself out.

// Each test file compiles its own copy of this module and uses only a part of it.
#![allow(dead_code)]

pub mod telegram;

use std::sync::{Arc, Mutex};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::crypto::aws_lc_rs;

use doorbell::config::Config;

pub const PASSWORD: &str = "router-secret";

pub type Row = Vec<(&'static str, &'static str)>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    None,
    /// Sends one ARP row, then an error.
    RefuseArp,
    /// Sends one ARP row, then closes the connection.
    CloseDuringArp,
    /// Accepts the login and never answers again.
    Hang,
}

pub struct Tables {
    pub leases: Vec<Row>,
    pub arp: Vec<Row>,
    pub fault: Fault,
    /// How many times the ARP table was asked for, which is once per poll.
    pub polls: u32,
}

pub struct FakeRouter {
    pub port: u16,
    pub tables: Arc<Mutex<Tables>>,
}

impl FakeRouter {
    pub async fn start(leases: Vec<Row>, arp: Vec<Row>) -> Self {
        Self::listen(leases, arp, None).await
    }

    /// Uses a new self-signed certificate.
    pub async fn start_tls(leases: Vec<Row>, arp: Vec<Row>) -> Self {
        let generated = rcgen::generate_simple_self_signed(["127.0.0.1".to_owned()]).unwrap();
        let key = generated.signing_key.serialize_der().try_into().unwrap();
        let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![generated.cert.der().clone()], key)
            .unwrap();
        Self::listen(leases, arp, Some(TlsAcceptor::from(Arc::new(config)))).await
    }

    async fn listen(leases: Vec<Row>, arp: Vec<Row>, tls: Option<TlsAcceptor>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let fault = Fault::None;
        let tables = Arc::new(Mutex::new(Tables {
            leases,
            arp,
            fault,
            polls: 0,
        }));

        let shared = tables.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (tables, tls) = (shared.clone(), tls.clone());
                tokio::spawn(async move {
                    match tls {
                        None => serve(stream, tables).await,
                        Some(tls) => match tls.accept(stream).await {
                            Ok(stream) => serve(stream, tables).await,
                            Err(_) => None,
                        },
                    }
                });
            }
        });
        Self { port, tables }
    }

    pub fn set_fault(&self, fault: Fault) {
        self.tables.lock().unwrap().fault = fault;
    }

    /// Configuration that points at this router. `extra` replaces other values.
    pub fn config(&self, extra: &[(&str, &str)]) -> Config {
        let mut config = Config::load(|name| {
            if let Some((_, value)) = extra.iter().find(|(key, _)| *key == name) {
                return Some((*value).to_owned());
            }
            match name {
                "MIKROTIK_ADDRESS" => Some("127.0.0.1".to_owned()),
                "MIKROTIK_API_PORT" => Some(self.port.to_string()),
                "MIKROTIK_USER" => Some("doorbell".to_owned()),
                "MIKROTIK_PASSWORD" => Some(PASSWORD.to_owned()),
                "TELEGRAM_BOT_TOKEN" => Some(telegram::TOKEN.to_owned()),
                "TELEGRAM_CHAT_ID" => Some(telegram::CHAT_ID.to_owned()),
                _ => None,
            }
        })
        .unwrap();
        // No test may reach the real service, even by mistake.
        config.telegram.api_url = "http://127.0.0.1:1".to_owned();
        config
    }
}

/// Returns `None` once the client has gone.
async fn serve(
    mut stream: impl AsyncRead + AsyncWrite + Unpin,
    tables: Arc<Mutex<Tables>>,
) -> Option<()> {
    let login = read_sentence(&mut stream).await?;
    if login != ["/login", "=name=doorbell", &format!("=password={PASSWORD}")] {
        let refusal = "=message=invalid user name or password (6)";
        send(&mut stream, &["!trap", refusal]).await?;
        send(&mut stream, &["!done"]).await?;
        return None;
    }
    send(&mut stream, &["!done"]).await?;

    loop {
        let request = read_sentence(&mut stream).await?;
        let (rows, fault) = {
            let mut tables = tables.lock().unwrap();
            match request[0].as_str() {
                "/ip/dhcp-server/lease/print" => (tables.leases.clone(), tables.fault),
                "/ip/arp/print" => {
                    tables.polls += 1;
                    (tables.arp.clone(), tables.fault)
                }
                other => panic!("unexpected command {other}"),
            }
        };
        let is_arp = request[0] == "/ip/arp/print";
        let fields: Vec<&str> = request[1].strip_prefix("=.proplist=")?.split(',').collect();

        if fault == Fault::Hang {
            std::future::pending::<()>().await;
        }
        if rows.is_empty() {
            send(&mut stream, &["!empty"]).await?;
        }
        for row in rows {
            // Like the real router, only return the fields that were asked for.
            let words: Vec<String> = row
                .iter()
                .filter(|(name, _)| fields.contains(name))
                .map(|(name, value)| format!("={name}={value}"))
                .collect();
            let mut sentence = vec!["!re"];
            sentence.extend(words.iter().map(String::as_str));
            send(&mut stream, &sentence).await?;

            match fault {
                Fault::CloseDuringArp if is_arp => return None,
                Fault::RefuseArp if is_arp => {
                    send(&mut stream, &["!trap", "=message=interrupted"]).await?;
                    break;
                }
                _ => {}
            }
        }
        send(&mut stream, &["!done"]).await?;
    }
}

async fn read_sentence(stream: &mut (impl AsyncRead + Unpin)) -> Option<Vec<String>> {
    let mut words = Vec::new();
    loop {
        let mut length = usize::from(stream.read_u8().await.ok()?);
        if length >= 0x80 {
            length = (length - 0x80) * 256 + usize::from(stream.read_u8().await.ok()?);
        }
        if length == 0 {
            return Some(words);
        }
        let mut word = vec![0; length];
        stream.read_exact(&mut word).await.ok()?;
        words.push(String::from_utf8(word).unwrap());
    }
}

async fn send(stream: &mut (impl AsyncWrite + Unpin), words: &[&str]) -> Option<()> {
    for word in words {
        let length = word.len();
        assert!(length < 0x4000);
        if length >= 0x80 {
            let high = u8::try_from(length / 256).unwrap();
            stream.write_u8(0x80 + high).await.ok()?;
        }
        let low = u8::try_from(length % 256).unwrap();
        stream.write_u8(low).await.ok()?;
        stream.write_all(word.as_bytes()).await.ok()?;
    }
    stream.write_u8(0).await.ok()?;
    stream.flush().await.ok()
}
