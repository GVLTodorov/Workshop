//! A fake Telegram bot API.

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::post;
use serde_json::{Value, json};
use tokio::net::TcpListener;

pub const TOKEN: &str = "telegram-secret";
pub const CHAT_ID: &str = "42";

#[derive(Clone, Copy)]
pub enum Answer {
    Accept,
    Refuse,
    RateLimit {
        seconds: u64,
    },
    /// An error page from something in between, which isn't JSON.
    Outage,
}

pub struct Chat {
    /// Accepted messages, oldest first.
    pub messages: Vec<String>,
    /// Every request, whatever the answer was.
    pub attempts: usize,
    pub answer: Answer,
}

pub struct FakeTelegram {
    pub url: String,
    pub chat: Arc<Mutex<Chat>>,
}

impl FakeTelegram {
    pub async fn start() -> Self {
        let chat = Arc::new(Mutex::new(Chat {
            messages: vec![],
            attempts: 0,
            answer: Answer::Accept,
        }));
        let app = Router::new()
            .route("/{bot}/sendMessage", post(send_message))
            .with_state(chat.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Self { url, chat }
    }

    pub fn set_answer(&self, answer: Answer) {
        self.chat.lock().unwrap().answer = answer;
    }

    pub fn messages(&self) -> Vec<String> {
        self.chat.lock().unwrap().messages.clone()
    }

    pub fn attempts(&self) -> usize {
        self.chat.lock().unwrap().attempts
    }
}

async fn send_message(
    State(chat): State<Arc<Mutex<Chat>>>,
    Path(bot): Path<String>,
    body: Bytes,
) -> (StatusCode, String) {
    let request: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(bot, format!("bot{TOKEN}"));
    assert_eq!(request["chat_id"], CHAT_ID);
    assert_eq!(request["parse_mode"], "HTML");

    let mut chat = chat.lock().unwrap();
    chat.attempts += 1;
    let (status, body) = match chat.answer {
        Answer::Accept => {
            let text = request["text"].as_str().unwrap().to_owned();
            chat.messages.push(text);
            (StatusCode::OK, json!({"ok": true, "result": {}}))
        }
        Answer::Refuse => (
            StatusCode::BAD_REQUEST,
            json!({"ok": false, "description": "Bad Request: chat not found"}),
        ),
        Answer::RateLimit { seconds } => (
            StatusCode::TOO_MANY_REQUESTS,
            json!({"ok": false, "description": "Too Many Requests", "parameters": {"retry_after": seconds}}),
        ),
        Answer::Outage => return (StatusCode::BAD_GATEWAY, "<html>".to_owned()),
    };
    (status, body.to_string())
}
