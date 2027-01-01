#![cfg(feature = "plus")]
//! A stand-in for the console, which serves the docs that the docs tools read.

use std::sync::{Arc, Mutex};

use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    task::JoinSet,
};

/// A path and its query, and what the console answers there.
pub type Route = (&'static str, Answer);

#[derive(Clone)]
pub struct Answer {
    status: u16,
    header: (&'static str, String),
    body: String,
}

impl Answer {
    pub fn markdown(body: &str) -> Self {
        Self::new(200, ("content-type", "text/markdown; charset=utf-8"), body)
    }

    pub fn json(body: &serde_json::Value) -> Self {
        Self::new(
            200,
            ("content-type", "application/json; charset=utf-8"),
            &body.to_string(),
        )
    }

    pub fn moved(location: &str) -> Self {
        Self::new(301, ("location", location), "")
    }

    pub fn new(status: u16, (name, value): (&'static str, &str), body: &str) -> Self {
        Self {
            status,
            header: (name, value.to_owned()),
            body: body.to_owned(),
        }
    }
}

/// Answers each route it is given, and `404` with HTML anywhere else, as the console does.
pub struct Console {
    url: reqwest::Url,
    routes: Arc<Mutex<Vec<Route>>>,
    requests: Arc<Mutex<Vec<String>>>,
    /// Stops the server when the test ends.
    _server: JoinSet<()>,
}

impl Console {
    pub async fn start(routes: Vec<Route>) -> Self {
        Self::start_with(|_origin| routes).await
    }

    /// Start with routes that name the console's own origin.
    #[expect(clippy::expect_used, reason = "test helper binding to loopback")]
    pub async fn start_with<F>(routes: F) -> Self
    where
        F: FnOnce(&str) -> Vec<Route>,
    {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("Failed to bind the console");
        let origin = format!("http://{}", listener.local_addr().expect("Missing address"));
        let url = origin.parse().expect("Invalid console URL");
        let routes = Arc::new(Mutex::new(routes(&origin)));
        let current = Arc::clone(&routes);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let received = Arc::clone(&requests);
        let mut server = JoinSet::new();
        server.spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let head = read_head(&mut stream).await;
                let answer = answer(&current.lock().expect("Poisoned routes"), &head);
                received.lock().expect("Poisoned requests").push(head);
                let Answer {
                    status,
                    header: (name, value),
                    body,
                } = answer;
                let response = format!(
                    "HTTP/1.1 {status} Status\r\n{name}: {value}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                // A client that has read enough hangs up before the end.
                let _sent = stream.write_all(response.as_bytes()).await;
            }
        });
        Self {
            url,
            routes,
            requests,
            _server: server,
        }
    }

    pub fn url(&self) -> reqwest::Url {
        self.url.clone()
    }

    /// Answer `routes` in place of the ones before, as a console does after its deploy.
    #[expect(clippy::expect_used, reason = "test helper")]
    pub fn serve(&self, routes: Vec<Route>) {
        *self.routes.lock().expect("Poisoned routes") = routes;
    }

    /// The head of every request so far.
    #[expect(clippy::expect_used, reason = "test helper")]
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().expect("Poisoned requests").clone()
    }
}

fn answer(routes: &[Route], head: &str) -> Answer {
    let path = head.split(' ').nth(1).unwrap_or_default();
    routes
        .iter()
        .find_map(|(route, answer)| (*route == path).then(|| answer.clone()))
        .unwrap_or_else(|| {
            Answer::new(
                404,
                ("content-type", "text/html; charset=utf-8"),
                "<!doctype html>",
            )
        })
}

async fn read_head(stream: &mut TcpStream) -> String {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let Ok(byte) = stream.read_u8().await else {
            break;
        };
        head.push(byte);
    }
    String::from_utf8_lossy(&head).into_owned()
}
