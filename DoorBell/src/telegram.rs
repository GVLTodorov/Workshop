//! Sends messages through the Telegram bot API (reqs.md, Section 4.3).

use std::error::Error;
use std::time::Duration;

use reqwest::StatusCode;
use reqwest::redirect::Policy;
use serde_json::{Value, json};
use thiserror::Error;

use crate::config::TelegramConfig;

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Error)]
pub enum TelegramError {
    /// Holds text rather than the original error, whose URL contains the bot token.
    #[error("request failed: {0}")]
    Request(String),
    #[error("Telegram asked to wait {} seconds", .0.as_secs())]
    RateLimited(Duration),
    #[error("Telegram refused the message: {status}: {description}")]
    Refused {
        status: StatusCode,
        description: String,
    },
}

impl From<reqwest::Error> for TelegramError {
    fn from(error: reqwest::Error) -> Self {
        let error = error.without_url();
        let mut text = error.to_string();
        // The useful part, such as "connection refused", is in the causes.
        let mut cause = error.source();
        while let Some(error) = cause {
            text.push_str(": ");
            text.push_str(&error.to_string());
            cause = error.source();
        }
        Self::Request(text)
    }
}

pub struct Client {
    http: reqwest::Client,
    url: String,
    chat_id: String,
}

impl Client {
    pub fn new(config: &TelegramConfig) -> Result<Self, TelegramError> {
        let http = reqwest::Client::builder()
            .timeout(TIMEOUT)
            .redirect(Policy::none())
            .build()?;
        Ok(Self {
            http,
            url: format!(
                "{}/bot{}/sendMessage",
                config.api_url,
                config.bot_token.expose()
            ),
            chat_id: config.chat_id.clone(),
        })
    }

    /// Sends `html`, which must already be escaped. Returns `Ok` only after Telegram has accepted
    /// the message.
    pub async fn send_message(&self, html: &str) -> Result<(), TelegramError> {
        let request = json!({
            "chat_id": self.chat_id,
            "text": html,
            "parse_mode": "HTML",
        });
        let response = self.http.post(&self.url).json(&request).send().await?;
        let status = response.status();
        // A proxy or an outage can answer with something that isn't JSON.
        let body: Value = serde_json::from_slice(&response.bytes().await?).unwrap_or_default();

        if status.is_success() && body["ok"] == true {
            return Ok(());
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            let seconds = body["parameters"]["retry_after"].as_u64().unwrap_or(0);
            return Err(TelegramError::RateLimited(Duration::from_secs(seconds)));
        }
        Err(TelegramError::Refused {
            status,
            description: body["description"]
                .as_str()
                .unwrap_or("no description")
                .to_owned(),
        })
    }
}
