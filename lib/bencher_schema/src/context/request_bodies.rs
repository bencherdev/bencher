//! The rules for the body of a request while it arrives, which hold for every endpoint that reads
//! one.
//!
//! A body has no limit on its whole time, so a large upload over a slow line goes on for as long
//! as it keeps its pace. The time in which the server works on the bytes that it has does not count
//! against it. Once the server waits for the next ones, all of the time until they come does.
//!
//! A body is on its way from the first time that the server waits for it. One that finds no slot
//! then is not refused at once, since its bytes can be here and only not be read yet.

use std::{
    collections::{HashMap, hash_map::Entry},
    net::SocketAddr,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
    task::{Context, Poll, ready},
    time::Duration,
};

use bytes::Bytes;
use dropshot::{Body, HttpError};
use http::Request;
use hyper::body::{Body as HttpBody, Frame, SizeHint};
use tokio::time::{Instant, Sleep};

use super::{Relay, ip_key::IpKey, remote_ip::remote_ip};
use crate::error::{ErrorCode, api_error, overload_error};

/// The longest that a body pauses, in which none of its bytes arrives.
const BODY_PAUSE: Duration = Duration::from_secs(30);
/// The longest that a body takes before its pace counts.
const BODY_START: Duration = Duration::from_secs(30);
/// The fewest bytes for each second, on average since its start, that a body arrives with.
const BODY_PACE: u32 = 1 << 10;
/// The longest that the server waits in all for a body that has no slot.
const BODY_GRACE: Duration = Duration::from_millis(1 << 6);
/// The most requests with a body on its way that one client address holds.
const CLIENT_BODIES: usize = 1 << 8;
/// The most requests with a body on its way that all clients together hold.
const SERVER_BODIES: usize = 1 << 9;

/// The requests whose body is read and on its way.
#[derive(Default)]
pub struct RequestBodies {
    held: Arc<Mutex<Held>>,
}

impl RequestBodies {
    /// The request with a body that keeps the rules, and what tells if they ended it.
    ///
    /// The client is the address that the request limits count, or else the `peer`. Its request
    /// has a slot from the first time that the server waits for the body until the body has
    /// arrived in full, has failed, or is dropped. A body that gets none fails.
    pub fn watch(
        &self,
        relay: &Relay,
        peer: SocketAddr,
        request: Request<Body>,
    ) -> (Request<Body>, BodyEnd) {
        let end = BodyEnd::default();
        let client = remote_ip(request.headers(), relay).unwrap_or_else(|| peer.ip());
        let request = request.map(|body| {
            Body::wrap(Arriving {
                body,
                end: end.clone(),
                held: Arc::clone(&self.held),
                client: client.into(),
                slot: None,
                arrived: 0,
                waited: Duration::ZERO,
                waiting: None,
                too_long: Box::pin(tokio::time::sleep(BODY_PAUSE)),
            })
        });
        (request, end)
    }
}

/// Why the rules ended a body, if they did, which a reader that turns each failure of the body
/// into an error of its own cannot tell.
#[derive(Clone, Default)]
pub struct BodyEnd {
    reason: Arc<OnceLock<RequestBodyError>>,
}

impl BodyEnd {
    /// The error of a request whose reader failed with `error`.
    pub fn error(&self, error: HttpError) -> HttpError {
        self.reason
            .get()
            .map_or(error, |reason| reason.into_http_error())
    }
}

/// Why a request is refused for its body, or ended.
#[derive(Debug, Clone, Copy, thiserror::Error)]
enum RequestBodyError {
    #[error(
        "Too many requests for IP address at once: {CLIENT_BODIES} request bodies are still on their way. Please, try again later."
    )]
    Client,
    #[error(
        "Too many requests at once: {SERVER_BODIES} request bodies are still on their way. Please, try again later."
    )]
    Server,
    #[error(
        "The request body arrived too slowly: it paused for {} seconds, or came with less than {BODY_PACE} bytes per second. Please, send the request again.",
        BODY_PAUSE.as_secs()
    )]
    Pace,
}

impl RequestBodyError {
    /// The error the API answers with, once counted.
    fn into_http_error(self) -> HttpError {
        #[cfg(feature = "otel")]
        bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::RequestBodyMax(match self {
            Self::Client => bencher_otel::RequestBodyLimit::Client,
            Self::Server => bencher_otel::RequestBodyLimit::Server,
            Self::Pace => bencher_otel::RequestBodyLimit::Pace,
        }));
        match self {
            Self::Client | Self::Server => overload_error(ErrorCode::ServerBusy, self),
            Self::Pace => api_error(ErrorCode::UploadStalled, self),
        }
    }
}

/// How many requests with a body on its way there are.
#[derive(Default)]
struct Held {
    server: usize,
    clients: HashMap<IpKey, usize>,
}

/// The slot of a request with a body on its way, given back when dropped.
struct Slot {
    held: Arc<Mutex<Held>>,
    client: IpKey,
}

impl Slot {
    fn take(held: &Arc<Mutex<Held>>, client: IpKey) -> Result<Self, RequestBodyError> {
        let mut counts = lock(held);
        let of_client = counts.clients.get(&client).copied().unwrap_or_default();
        if of_client >= CLIENT_BODIES {
            return Err(RequestBodyError::Client);
        }
        if counts.server >= SERVER_BODIES {
            return Err(RequestBodyError::Server);
        }
        counts.clients.insert(client, of_client + 1);
        counts.server += 1;
        drop(counts);
        Ok(Self {
            held: Arc::clone(held),
            client,
        })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut counts = lock(&self.held);
        counts.server -= 1;
        if let Entry::Occupied(mut of_client) = counts.clients.entry(self.client) {
            *of_client.get_mut() -= 1;
            if *of_client.get() == 0 {
                of_client.remove();
            }
        }
    }
}

fn lock(held: &Mutex<Held>) -> MutexGuard<'_, Held> {
    held.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A body that fails when it gets no slot or does not keep its pace.
struct Arriving {
    body: Body,
    end: BodyEnd,
    held: Arc<Mutex<Held>>,
    client: IpKey,
    /// The request's slot, from the first wait until the body has arrived in full or has failed.
    slot: Option<Slot>,
    arrived: u64,
    /// How long the server has waited for the bytes that have arrived.
    waited: Duration,
    /// Since when the server waits for the next ones.
    waiting: Option<Instant>,
    /// When that wait is too long.
    too_long: Pin<Box<Sleep>>,
}

impl Arriving {
    /// Waits for the next byte, and is ready with the reason once the body has to end instead.
    fn poll_wait(&mut self, cx: &mut Context<'_>) -> Poll<RequestBodyError> {
        let since = *self.waiting.get_or_insert_with(Instant::now);
        let (patience, reason) = match self.take_slot() {
            Ok(()) => (self.patience(), RequestBodyError::Pace),
            Err(refusal) => (BODY_GRACE.saturating_sub(self.waited), refusal),
        };
        self.too_long.as_mut().reset(since + patience);
        self.too_long.as_mut().poll(cx).map(|()| reason)
    }

    fn take_slot(&mut self) -> Result<(), RequestBodyError> {
        // A body that has all of its bytes can still be about to tell its end.
        if self.slot.is_none() && !self.body.is_end_stream() {
            self.slot = Some(Slot::take(&self.held, self.client)?);
        }
        Ok(())
    }

    /// How long the server waits for the next byte of a body with a slot.
    fn patience(&self) -> Duration {
        BODY_START
            .max(Duration::from_secs(self.arrived) / BODY_PACE)
            .saturating_sub(self.waited)
            .min(BODY_PAUSE)
    }
}

impl HttpBody for Arriving {
    type Data = Bytes;
    type Error = <Body as HttpBody>::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = &mut *self;
        let Poll::Ready(frame) = Pin::new(&mut this.body).poll_frame(cx) else {
            let reason = ready!(this.poll_wait(cx));
            this.slot = None;
            let reason = *this.end.reason.get_or_init(|| reason);
            return Poll::Ready(Some(Err(Box::new(reason))));
        };
        let bytes = if let Some(Ok(frame)) = &frame {
            frame.data_ref().map_or(0, Bytes::len)
        } else {
            this.slot = None;
            0
        };
        // A frame with no bytes ends no wait for them.
        if bytes > 0
            && let Some(since) = this.waiting.take()
        {
            this.waited += since.elapsed();
        }
        this.arrived += bytes as u64;
        if this.body.is_end_stream() {
            this.slot = None;
        }
        Poll::Ready(frame)
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        net::SocketAddr,
        pin::{Pin, pin},
        task::{Context, Poll, Waker},
        time::Duration,
    };

    use bencher_json::{RELAY_CLIENT_IP, RELAY_SECRET, Secret};
    use bytes::Bytes;
    use dropshot::{Body, ErrorStatusCode, HttpError};
    use http::Request;
    use hyper::body::{Body as HttpBody, Frame};
    use tokio::{
        sync::mpsc,
        time::{Instant, sleep, timeout},
    };

    use super::{BodyEnd, CLIENT_BODIES, RequestBodies, SERVER_BODIES, lock};
    use crate::context::Relay;

    type Frames = mpsc::Sender<Result<Bytes, HttpError>>;

    /// A body with the frames that a test sends, which ends with the last sender.
    struct Sent {
        frames: mpsc::Receiver<Result<Bytes, HttpError>>,
        /// How many bytes are still to come, for a body that tells its length.
        left: Option<usize>,
        _sender: Option<Frames>,
    }

    fn sent(length: Option<usize>) -> (Frames, Body) {
        let (sender, frames) = mpsc::channel(1);
        let body = Sent {
            frames,
            left: length,
            _sender: None,
        };
        (sender, Body::wrap(body))
    }

    /// A body that never arrives.
    fn never() -> Body {
        let (sender, frames) = mpsc::channel(1);
        Body::wrap(Sent {
            frames,
            left: None,
            _sender: Some(sender),
        })
    }

    impl HttpBody for Sent {
        type Data = Bytes;
        type Error = HttpError;

        fn poll_frame(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Option<Result<Frame<Bytes>, HttpError>>> {
            let frame = std::task::ready!(self.frames.poll_recv(cx));
            if let (Some(Ok(bytes)), Some(left)) = (&frame, &mut self.left) {
                *left -= bytes.len();
            }
            Poll::Ready(frame.map(|bytes| bytes.map(Frame::data)))
        }

        fn is_end_stream(&self) -> bool {
            self.left == Some(0)
        }
    }

    const PEER: &str = "192.0.2.1:50000";

    const RELAY: &str = "relay";

    const OF_CLIENT: &str = "Too many requests for IP address at once: 256 request bodies are still on their way. Please, try again later.";
    const OF_ALL: &str = "Too many requests at once: 512 request bodies are still on their way. Please, try again later.";

    fn watch(bodies: &RequestBodies, peer: &str, headers: &[(&str, &str)], body: Body) -> Watched {
        let (request, end) = bodies.watch(&relay(), address(peer), request(headers, body));
        Watched {
            body: request.into_body(),
            end,
        }
    }

    fn relay() -> Relay {
        let secret: Secret = RELAY.parse().unwrap();
        Relay::new(Some(&secret))
    }

    fn address(peer: &str) -> SocketAddr {
        peer.parse().unwrap()
    }

    fn request(headers: &[(&str, &str)], body: Body) -> Request<Body> {
        headers
            .iter()
            .fold(Request::builder(), |request, (name, value)| {
                request.header(*name, *value)
            })
            .body(body)
            .unwrap()
    }

    /// The body of a request, and what tells if the rules ended it.
    struct Watched {
        body: Body,
        end: BodyEnd,
    }

    impl Watched {
        /// The next bytes of the body, `None` at its end. As with Dropshot, each failure of the
        /// body is an error with the status 400 until the rules have their say.
        async fn next(&mut self) -> Result<Option<Bytes>, HttpError> {
            std::future::poll_fn(|cx| pin!(&mut self.body).poll_frame(cx))
                .await
                .transpose()
                .map(|frame| frame.and_then(|frame| frame.into_data().ok()))
                .map_err(|error| HttpError::for_bad_request(None, error.to_string()))
                .map_err(|error| self.end.error(error))
        }

        /// What `next` gives, if it does not have to wait.
        fn poll_next(&mut self) -> Poll<Result<Option<Bytes>, HttpError>> {
            pin!(self.next()).poll(&mut Context::from_waker(Waker::noop()))
        }
    }

    /// A request that goes on to wait for its body.
    fn hold(bodies: &RequestBodies, peer: &str, headers: &[(&str, &str)]) -> Watched {
        let mut body = watch(bodies, peer, headers, never());
        assert!(body.poll_next().is_pending());
        body
    }

    /// What a request is refused with whose body stays away, unless it goes on to wait.
    async fn refusal(
        bodies: &RequestBodies,
        peer: &str,
        headers: &[(&str, &str)],
    ) -> Option<String> {
        let mut body = hold(bodies, peer, headers);
        let read = timeout(Duration::from_secs(1), body.next()).await.ok()?;
        Some(reason(&read.unwrap_err()))
    }

    /// Why a request found no slot, as its client and the log read it.
    fn reason(error: &HttpError) -> String {
        assert_eq!(error.status_code, ErrorStatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(error.error_code.as_deref(), Some("server_busy"));
        assert!(error.headers.as_ref().unwrap().contains_key("retry-after"));
        let (message, _docs) = error.external_message.split_once('\n').unwrap();
        assert_eq!(message, error.internal_message);
        message.to_owned()
    }

    fn is_stalled(error: &HttpError) -> bool {
        error.status_code == ErrorStatusCode::REQUEST_TIMEOUT
            && error.error_code.as_deref() == Some("upload_stalled")
    }

    /// How a body ends whose frames of so many bytes each come so many seconds after the one
    /// before, with the last pause before its end: whether it arrives, and after how long it ends.
    async fn read(frames: &[(u64, usize)], last_pause: u64) -> (bool, Duration) {
        let (sender, body) = sent(None);
        let mut body = watch(&RequestBodies::default(), PEER, &[], body);
        let began = Instant::now();
        let send = async move {
            for (pause, bytes) in frames {
                sleep(Duration::from_secs(*pause)).await;
                if sender.send(Ok(vec![0; *bytes].into())).await.is_err() {
                    return;
                }
            }
            sleep(Duration::from_secs(last_pause)).await;
        };
        let read = async move {
            loop {
                match body.next().await {
                    Ok(Some(_bytes)) => {},
                    Ok(None) => return (true, began.elapsed()),
                    Err(error) => {
                        assert!(is_stalled(&error), "{error:?}");
                        return (false, began.elapsed());
                    },
                }
            }
        };
        tokio::join!(send, read).1
    }

    // Fails if a body goes on past a pause that is too long or behind its pace, if empty frames
    // stand for bytes, or if one ends that keeps its pace, for its pauses or for its whole time.
    #[tokio::test(start_paused = true)]
    async fn a_body_ends_when_it_pauses_too_long_or_falls_behind() {
        const MIB: usize = 1 << 20;

        for (frames, last_pause, arrives, seconds) in [
            (vec![], 31, false, 30),
            (vec![(0, MIB)], 31, false, 30),
            (vec![(29, 1)], 31, false, 30),
            (vec![(1, 1000); 60], 0, false, 30),
            (vec![(31, MIB)], 0, false, 30),
            (vec![(29, MIB), (31, MIB)], 0, false, 59),
            (
                [vec![(0, 60 << 10)], vec![(20, 1); 9]].concat(),
                0,
                false,
                60,
            ),
            (vec![(10, 0); 6], 0, false, 30),
            ([vec![(0, MIB)], vec![(10, 0); 6]].concat(), 0, false, 30),
            (vec![], 29, true, 29),
            (vec![(29, 1)], 0, true, 29),
            (vec![(1, 1100); 6000], 0, true, 6000),
            (
                [vec![(0, 40 << 10)], vec![(29, 40 << 10); 100]].concat(),
                0,
                true,
                2900,
            ),
            ([vec![(0, 60 << 10)], vec![(29, 1)]].concat(), 29, true, 58),
        ] {
            let (arrived, took) = read(&frames, last_pause).await;
            let first = frames.iter().take(3).collect::<Vec<_>>();
            assert_eq!(
                (arrived, took.as_secs()),
                (arrives, seconds),
                "{first:?} of {}, and {last_pause}",
                frames.len()
            );
        }
    }

    // Fails if the time counts against a body in which the server works on the bytes that it has.
    #[tokio::test(start_paused = true)]
    async fn the_work_of_the_server_counts_against_no_body() {
        let (sender, body) = sent(None);
        let mut body = watch(&RequestBodies::default(), PEER, &[], body);
        sleep(Duration::from_mins(5)).await;
        for _ in 0..10 {
            sender.send(Ok(Bytes::from_static(b"1"))).await.unwrap();
            assert!(body.next().await.unwrap().is_some());
            sleep(Duration::from_mins(5)).await;
        }
        let late = async {
            sleep(Duration::from_secs(29)).await;
            sender.send(Ok(Bytes::from_static(b"1"))).await.unwrap();
        };
        let (read, ()) = tokio::join!(body.next(), late);
        assert!(read.unwrap().is_some());
    }

    // Fails if a client, or all of them, hold more bodies than they may, or fewer.
    #[tokio::test(start_paused = true)]
    async fn a_client_and_all_clients_hold_only_so_many_bodies() {
        const CLIENTS: usize = 2;

        let bodies = RequestBodies::default();
        let peer = |n: usize| format!("192.0.2.{n}:50000");
        let refusal = async |n: usize| refusal(&bodies, &peer(n), &[]).await;
        let mut held: Vec<_> = (0..SERVER_BODIES - 1)
            .map(|n| hold(&bodies, &peer(n % CLIENTS), &[]))
            .collect();
        assert_eq!(SERVER_BODIES, CLIENTS * CLIENT_BODIES);
        assert_eq!(refusal(1).await, None);
        held.push(hold(&bodies, &peer(1), &[]));
        assert_eq!(refusal(0).await.unwrap(), OF_CLIENT);
        assert_eq!(refusal(CLIENTS).await.unwrap(), OF_ALL);

        drop(held.swap_remove(0));
        assert_eq!(refusal(1).await.unwrap(), OF_CLIENT);
        assert_eq!(refusal(CLIENTS).await, None);
    }

    // Fails if the image pushes of 32 CI jobs at 1 address, each with 6 layers at once, refuse one
    // another: not every registry client sends a refused layer again.
    #[tokio::test(start_paused = true)]
    async fn the_pushes_of_many_jobs_at_an_address_find_slots() {
        const JOBS: usize = 32;
        const LAYERS: usize = 6;

        let bodies = RequestBodies::default();
        let _held: Vec<_> = std::iter::repeat_with(|| hold(&bodies, PEER, &[]))
            .take(JOBS * LAYERS - 1)
            .collect();
        assert_eq!(refusal(&bodies, PEER, &[]).await, None);
    }

    // Fails if a body loses its slot between its bytes, so that a later request takes it.
    #[tokio::test(start_paused = true)]
    async fn a_body_keeps_its_slot_until_it_has_arrived() {
        let bodies = RequestBodies::default();
        let (sender, body) = sent(None);
        let mut first = watch(&bodies, PEER, &[], body);
        assert!(first.poll_next().is_pending());
        let _others: Vec<_> = std::iter::repeat_with(|| hold(&bodies, PEER, &[]))
            .take(CLIENT_BODIES - 1)
            .collect();
        for _ in 0..2 {
            sleep(Duration::from_secs(1)).await;
            sender.try_send(Ok(Bytes::from_static(b"1"))).unwrap();
            assert!(first.next().await.unwrap().is_some());
            assert_eq!(refusal(&bodies, PEER, &[]).await.unwrap(), OF_CLIENT);
        }
    }

    // Fails if a request whose body is here is refused for the bodies of others, if one whose body
    // is not goes on beside them for as long as each of its waits is short, or if one is refused
    // although a slot is free again in time.
    #[tokio::test(start_paused = true)]
    async fn a_body_that_finds_no_slot_has_only_a_moment_to_arrive() {
        let bodies = RequestBodies::default();
        let mut held: Vec<_> = std::iter::repeat_with(|| hold(&bodies, PEER, &[]))
            .take(CLIENT_BODIES)
            .collect();
        for (pieces, pause, refused_after) in [
            (0, 0, None),
            (1, 0, None),
            (60, 1, None),
            (60, 2, Some(64)),
            (1, 100, Some(64)),
        ] {
            let (sender, body) = sent(Some(pieces));
            let mut body = watch(&bodies, PEER, &[], body);
            let began = Instant::now();
            let send = async {
                for _ in 0..pieces {
                    sleep(Duration::from_millis(pause)).await;
                    if sender.send(Ok(Bytes::from_static(b"1"))).await.is_err() {
                        return;
                    }
                }
                // The end of the body comes later than its last byte.
                sleep(Duration::from_millis(100)).await;
                drop(sender);
            };
            let read = async move {
                loop {
                    match body.next().await {
                        Ok(Some(_bytes)) => {},
                        Ok(None) => return None,
                        Err(error) => {
                            assert_eq!(reason(&error), OF_CLIENT);
                            return Some(began.elapsed().as_millis());
                        },
                    }
                }
            };
            let ((), refused) = tokio::join!(send, read);
            assert_eq!(refused, refused_after, "{pieces} each {pause} ms");
        }

        let mut late = watch(&bodies, PEER, &[], never());
        let free = async {
            sleep(Duration::from_millis(50)).await;
            drop(held.pop());
        };
        let (read, ()) = tokio::join!(late.next(), free);
        assert!(is_stalled(&read.unwrap_err()));
    }

    // Fails if a body has a slot before the server waits for it, or once it has arrived in full, has
    // failed, or is dropped, or if the server keeps an entry for a client that has none.
    #[tokio::test(start_paused = true)]
    async fn a_body_that_ended_leaves_nothing() {
        let bodies = RequestBodies::default();
        let held = || {
            let held = lock(&bodies.held);
            (held.server, held.clients.len())
        };
        let wait = |length| {
            let (sender, body) = sent(length);
            let mut body = watch(&bodies, PEER, &[], body);
            assert_eq!(held(), (0, 0));
            assert!(body.poll_next().is_pending());
            assert_eq!(held(), (1, 1));
            (sender, body)
        };

        // It has all of its bytes, and is still to tell its end.
        let (sender, mut whole) = wait(Some("whole".len()));
        sender.try_send(Ok("whole".into())).unwrap();
        assert_eq!(whole.next().await.unwrap().unwrap(), "whole");
        assert_eq!(held(), (0, 0));
        assert!(whole.poll_next().is_pending());
        assert_eq!(held(), (0, 0));

        let (sender, mut ended) = wait(None);
        drop(sender);
        assert_eq!(ended.next().await.unwrap(), None);
        assert_eq!(held(), (0, 0));

        let (sender, mut failed) = wait(None);
        let error = HttpError::for_bad_request(None, "The connection is gone".to_owned());
        sender.try_send(Err(error)).unwrap();
        let error = failed.next().await.unwrap_err();
        assert_eq!(error.status_code, ErrorStatusCode::BAD_REQUEST);
        assert_eq!(held(), (0, 0));

        let (_sender, mut stalled) = wait(None);
        let ended = timeout(Duration::from_mins(1), stalled.next()).await;
        assert!(is_stalled(&ended.unwrap().unwrap_err()));
        assert_eq!(held(), (0, 0));

        let (_sender, dropped) = wait(None);
        drop(dropped);
        assert_eq!(held(), (0, 0));
    }

    // Fails if a client is anyone but who the request limits take it for, or, when no header names
    // it, the peer of the connection.
    #[tokio::test(start_paused = true)]
    async fn a_client_is_the_one_that_the_request_limits_count() {
        const OTHER_PEER: &str = "192.0.2.2:50000";

        let relayed = [(RELAY_SECRET, RELAY), (RELAY_CLIENT_IP, "203.0.113.7")];
        let forged = [(RELAY_SECRET, "other"), (RELAY_CLIENT_IP, "203.0.113.7")];
        let edge = [("Fly-Client-IP", "203.0.113.7")];
        let proxy = [("X-Forwarded-For", "203.0.113.7, 10.0.0.1")];
        let subscriber = [("X-Forwarded-For", "2001:db8::1")];
        let neighbor = [("X-Forwarded-For", "2001:db8::2")];
        let other_network = [("X-Forwarded-For", "2001:db8:0:1::1")];
        for (holder, one, another) in [
            (
                (PEER, &relayed[..]),
                (OTHER_PEER, &edge[..]),
                (PEER, &[][..]),
            ),
            ((PEER, &edge), (OTHER_PEER, &proxy), (PEER, &[])),
            (
                (PEER, &forged),
                ("192.0.2.1:50001", &[]),
                (OTHER_PEER, &relayed),
            ),
            (
                (PEER, &subscriber),
                (OTHER_PEER, &neighbor),
                (PEER, &other_network),
            ),
            (
                ("[::ffff:192.0.2.1]:1", &[]),
                (PEER, &[]),
                (OTHER_PEER, &[]),
            ),
        ] {
            let bodies = RequestBodies::default();
            let held: Vec<_> = std::iter::repeat_with(|| hold(&bodies, holder.0, holder.1))
                .take(CLIENT_BODIES)
                .collect();
            assert_eq!(
                refusal(&bodies, one.0, one.1).await.as_deref(),
                Some(OF_CLIENT),
                "{one:?} is not {holder:?}"
            );
            assert_eq!(
                refusal(&bodies, another.0, another.1).await,
                None,
                "{another:?} is {holder:?}"
            );
            drop(held);
        }
    }
}
