//! A small client for the classic RouterOS API. It can log in and read tables with `print`, and
//! nothing else, so it can't change the router.
//!
//! Protocol: <https://help.mikrotik.com/docs/spaces/ROS/pages/47579160/API>

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use rustls_platform_verifier::Verifier;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::client::danger::{
    HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier,
};
use tokio_rustls::rustls::crypto::{
    WebPkiSupportedAlgorithms, aws_lc_rs, verify_tls12_signature, verify_tls13_signature,
};
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use tokio_rustls::rustls::{self, ClientConfig, DigitallySignedStruct, SignatureScheme};

use crate::config::RouterConfig;

/// Far above any real value. It stops a wrong port or a broken peer from using up the memory.
const MAX_WORD_LENGTH: u32 = 64 * 1024;

#[derive(Debug, Error)]
pub enum RouterError {
    #[error("{0} timed out")]
    Timeout(String),
    #[error("connection failed: {0}")]
    Io(#[from] io::Error),
    #[error("TLS setup failed: {0}")]
    Tls(#[from] rustls::Error),
    #[error("MIKROTIK_ADDRESS is not a valid host name or IP address")]
    Address,
    #[error("the router refused {command}: {message}")]
    Refused { command: String, message: String },
    #[error("the router ended the session: {0}")]
    Fatal(String),
    #[error("unexpected reply from the router: {0}")]
    Protocol(&'static str),
}

/// One table row, as field name and value.
pub type Record = HashMap<String, String>;

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

pub struct Client {
    config: RouterConfig,
    tls: Option<(TlsConnector, ServerName<'static>)>,
}

impl Client {
    /// Doesn't connect, so it succeeds while the router is unreachable.
    pub fn new(config: &RouterConfig) -> Result<Self, RouterError> {
        let tls = if config.use_tls {
            let name =
                ServerName::try_from(config.address.clone()).map_err(|_| RouterError::Address)?;
            Some((tls_connector(config.insecure_skip_verify)?, name))
        } else {
            None
        };
        Ok(Self {
            config: config.clone(),
            tls,
        })
    }

    /// Connects and logs in.
    pub async fn connect(&self) -> Result<Session, RouterError> {
        let stream = timeout(self.config.timeout, self.open())
            .await
            .map_err(|_| RouterError::Timeout("connecting".to_owned()))??;
        let mut session = Session {
            stream: BufReader::new(stream),
            timeout: self.config.timeout,
        };

        let name = format!("=name={}", self.config.user);
        let password = format!("=password={}", self.config.password.expose());
        let reply = session.request("/login", &[&name, &password]).await?;
        // Older versions answer with a challenge instead of checking the password.
        if reply.done.contains_key("ret") {
            return Err(RouterError::Protocol("RouterOS 6.43 or newer is required"));
        }
        Ok(session)
    }

    async fn open(&self) -> io::Result<Box<dyn Stream>> {
        let tcp = TcpStream::connect((self.config.address.as_str(), self.config.port)).await?;
        Ok(match &self.tls {
            Some((connector, name)) => Box::new(connector.connect(name.clone(), tcp).await?),
            None => Box::new(tcp),
        })
    }
}

/// A logged-in connection. Drop it after an error: a late reply would be taken for the next one.
pub struct Session {
    stream: BufReader<Box<dyn Stream>>,
    timeout: Duration,
}

struct Reply {
    records: Vec<Record>,
    done: Record,
}

impl Session {
    /// Reads the chosen `fields` of every row in the table at `path`. If the router reports an
    /// error part of the way through, the rows before it are discarded.
    pub async fn print(&mut self, path: &str, fields: &[&str]) -> Result<Vec<Record>, RouterError> {
        let fields = format!("=.proplist={}", fields.join(","));
        let reply = self.request(&format!("{path}/print"), &[&fields]).await?;
        Ok(reply.records)
    }

    async fn request(&mut self, command: &str, words: &[&str]) -> Result<Reply, RouterError> {
        timeout(self.timeout, self.exchange(command, words))
            .await
            .map_err(|_| RouterError::Timeout(command.to_owned()))?
    }

    async fn exchange(&mut self, command: &str, words: &[&str]) -> Result<Reply, RouterError> {
        let mut request = Vec::new();
        encode_word(&mut request, command)?;
        for word in words {
            encode_word(&mut request, word)?;
        }
        request.push(0);
        self.stream.write_all(&request).await?;
        self.stream.flush().await?;

        let mut records = Vec::new();
        let mut refusal = None;
        loop {
            let sentence = read_sentence(&mut self.stream).await?;
            match sentence.first().map(String::as_str) {
                Some("!re") => records.push(attributes(&sentence)),
                // RouterOS 7.18 and newer send this for a table without rows.
                Some("!empty") => {}
                // `!done` still follows, so keep reading.
                Some("!trap") => {
                    let message = attributes(&sentence).remove("message");
                    refusal = refusal.or(Some(message.unwrap_or_else(|| "no reason".to_owned())));
                }
                Some("!fatal") => return Err(RouterError::Fatal(sentence[1..].join(" "))),
                Some("!done") => {
                    return match refusal {
                        Some(message) => Err(RouterError::Refused {
                            command: command.to_owned(),
                            message,
                        }),
                        None => Ok(Reply {
                            records,
                            done: attributes(&sentence),
                        }),
                    };
                }
                _ => return Err(RouterError::Protocol("not a RouterOS API reply")),
            }
        }
    }
}

/// Parses the `=name=value` words of a sentence.
fn attributes(sentence: &[String]) -> Record {
    sentence
        .iter()
        .filter_map(|word| word.strip_prefix('=')?.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

/// A word is its length and then its bytes. The protocol has longer lengths too, but no request
/// here needs them.
fn encode_word(output: &mut Vec<u8>, word: &str) -> Result<(), RouterError> {
    match u16::try_from(word.len()) {
        Ok(length @ 0..0x80) => output.extend(&length.to_be_bytes()[1..]),
        Ok(length @ 0x80..0x4000) => output.extend((length | 0x8000).to_be_bytes()),
        _ => return Err(RouterError::Protocol("a request is too long to send")),
    }
    output.extend(word.as_bytes());
    Ok(())
}

/// A sentence is a list of words that ends with an empty one.
async fn read_sentence(stream: &mut (impl AsyncRead + Unpin)) -> Result<Vec<String>, RouterError> {
    let mut words = Vec::new();
    loop {
        let word = read_word(stream).await?;
        if word.is_empty() {
            return Ok(words);
        }
        words.push(word);
    }
}

/// RouterOS doesn't promise UTF-8, so bytes that aren't are replaced rather than refused.
async fn read_word(stream: &mut (impl AsyncRead + Unpin)) -> Result<String, RouterError> {
    // The first byte's high bits say how many more length bytes follow.
    let first = stream.read_u8().await?;
    let (mut length, extra_bytes) = match first {
        0x00..=0x7F => (u32::from(first), 0),
        0x80..=0xBF => (u32::from(first & 0x3F), 1),
        0xC0..=0xDF => (u32::from(first & 0x1F), 2),
        0xE0..=0xEF => (u32::from(first & 0x0F), 3),
        0xF0 => (0, 4),
        _ => return Err(RouterError::Protocol("invalid word length")),
    };
    for _ in 0..extra_bytes {
        length = (length << 8) | u32::from(stream.read_u8().await?);
    }
    if length > MAX_WORD_LENGTH {
        return Err(RouterError::Protocol("a word is too long"));
    }

    let mut word = vec![0; length as usize];
    stream.read_exact(&mut word).await?;
    Ok(String::from_utf8_lossy(&word).into_owned())
}

fn tls_connector(insecure_skip_verify: bool) -> Result<TlsConnector, rustls::Error> {
    let provider = Arc::new(aws_lc_rs::default_provider());
    let verifier: Arc<dyn ServerCertVerifier> = if insecure_skip_verify {
        Arc::new(AnyCertificate(provider.signature_verification_algorithms))
    } else {
        Arc::new(Verifier::new(provider.clone())?)
    };
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

/// Accepts any certificate, for `MIKROTIK_INSECURE_SKIP_VERIFY`.
#[derive(Debug)]
struct AnyCertificate(WebPkiSupportedAlgorithms);

impl ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, certificate, signature, &self.0)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        certificate: &CertificateDer<'_>,
        signature: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, certificate, signature, &self.0)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_word_lengths() {
        for (length, prefix) in [
            (0, &[0x00][..]),
            (0x7F, &[0x7F]),
            (0x80, &[0x80, 0x80]),
            (0x3FFF, &[0xBF, 0xFF]),
        ] {
            let mut output = Vec::new();
            encode_word(&mut output, &"a".repeat(length)).unwrap();
            assert_eq!(&output[..prefix.len()], prefix);
            assert_eq!(output.len(), prefix.len() + length);
        }
        assert!(encode_word(&mut Vec::new(), &"a".repeat(0x4000)).is_err());
    }

    #[tokio::test]
    async fn decodes_every_length_form() {
        for (prefix, length) in [
            (&[0x7F][..], 0x7F),
            (&[0x80, 0x80], 0x80),
            (&[0xC0, 0x40, 0x00], 0x4000),
            (&[0xE0, 0x00, 0x40, 0x01], 0x4001),
            (&[0xF0, 0x00, 0x00, 0x40, 0x02], 0x4002),
        ] {
            let mut input = prefix.to_vec();
            input.resize(prefix.len() + length, b'a');
            assert_eq!(read_word(&mut &input[..]).await.unwrap().len(), length);
        }
    }

    #[tokio::test]
    async fn rejects_broken_words() {
        for input in [
            &[0xF8][..],                     // reserved control byte
            &[0xF0, 0xFF, 0xFF, 0xFF, 0xFF], // 4 GB
            &[0x05, b'a'],                   // cut short
            &[],                             // closed
        ] {
            assert!(read_word(&mut &input[..]).await.is_err(), "{input:?}");
        }
    }

    #[tokio::test]
    async fn replaces_invalid_utf8() {
        let word = read_word(&mut &[0x02, b'a', 0xE9][..]).await.unwrap();
        assert_eq!(word, "a\u{FFFD}");
    }

    #[test]
    fn values_may_contain_equals_signs() {
        let sentence = ["!re", "=comment=a=b", "=empty=", ".tag=1"].map(str::to_owned);
        let record = attributes(&sentence);
        assert_eq!(record["comment"], "a=b");
        assert_eq!(record["empty"], "");
        assert_eq!(record.len(), 2);
    }
}
