//! A Stripe API on localhost for offline tests of the biller's calls, in this crate's tests and,
//! behind `test-stub`, in the API's.
//!
//! The stub holds Stripe objects fully expanded and answers a read with the fields the
//! request did not expand collapsed to their ids, as Stripe does. It records every
//! request, a subscription update merges its `metadata` and `cancel_at_period_end` into the
//! stored object, a subscription cancel marks it canceled, a checkout session is made and
//! expired, and a meter event is answered as Stripe makes it. The answer to a request with an
//! idempotency key is the one to each later request with the same key. A test pays a checkout
//! session, can hold every answer back for a while, or every answer or those to reads alone until
//! it releases them, as a Stripe that stalls does, can set one answer to every request, as a Stripe
//! that fails does, can have every request end without an answer, and can stop at 1 request to
//! change something before its answer.
#![expect(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    reason = "test support, where any error fails the test"
)]

use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{Arc, Mutex},
    time::Duration,
};

use serde_json::{Value, json};
use stripe_shared::ProductId;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    sync::{oneshot, watch},
    task::JoinSet,
};

use bencher_json::organization::plan::DEFAULT_PRICE_NAME;
use stripe_shared::{Price, PriceBillingScheme, PriceType};
use stripe_types::{Currency, Expandable};

use crate::products::{Product, Products};

/// Far longer than a request takes to come to the stub.
const REACHED_TIMEOUT: Duration = Duration::from_mins(1);

/// One request the stub answered.
#[derive(Debug, Clone)]
pub struct StubRequest {
    pub method: String,
    pub path: String,
    /// The decoded query, as `key=value` pairs.
    pub query: Vec<(String, String)>,
    /// The decoded form body, as `key=value` pairs.
    pub form: Vec<(String, String)>,
    pub idempotency_key: Option<String>,
}

impl StubRequest {
    fn query_value(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find_map(|(key, value)| (key == name).then_some(value.as_str()))
    }

    fn expand(&self) -> Vec<String> {
        self.query
            .iter()
            .filter(|(key, _)| key.starts_with("expand"))
            .map(|(_, value)| value.clone())
            .collect()
    }
}

/// The Stripe objects the stub serves, by id.
#[derive(Debug, Default)]
pub struct StubObjects {
    pub subscriptions: HashMap<String, Value>,
    pub sessions: HashMap<String, Value>,
    /// The customers with no subscription. Each other one is in its subscription.
    pub customers: HashMap<String, Value>,
}

#[derive(Debug, Default)]
struct StubState {
    objects: StubObjects,
    requests: Vec<StubRequest>,
    /// How long every answer waits before it is sent.
    delay: Option<Duration>,
    /// The status and the body of every answer, in place of one from the objects.
    answer: Option<(u16, String)>,
    /// Whether every connection closes without an answer.
    is_hung_up: bool,
    /// The request that a test waits for.
    hold: Option<Hold>,
    /// The method and the path that Stripe answers with an error, and its status.
    broken: Option<(&'static str, &'static str, u16)>,
    /// The first request with each idempotency key.
    keyed: HashMap<String, Keyed>,
}

#[derive(Debug)]
struct Keyed {
    form: Vec<(String, String)>,
    /// None while the stub is still at it.
    answer: Option<(u16, String)>,
}

impl StubState {
    /// The answer to a request whose idempotency key an earlier one had. Stripe refuses it while it
    /// still answers the earlier one, and when it asks for something else.
    fn replay(&mut self, request: &StubRequest) -> Option<(u16, String)> {
        let key = request.idempotency_key.clone()?;
        match self.keyed.entry(key) {
            Entry::Vacant(entry) => {
                entry.insert(Keyed {
                    form: request.form.clone(),
                    answer: None,
                });
                None
            },
            Entry::Occupied(entry) => {
                let Keyed { form, answer } = entry.get();
                Some(if let Some(answer) = answer {
                    if *form == request.form {
                        answer.clone()
                    } else {
                        error(
                            400,
                            "idempotency_error",
                            "The first request was another one",
                        )
                    }
                } else {
                    error(409, "idempotency_error", "The first request goes on")
                })
            },
        }
    }
}

#[derive(Debug)]
struct Hold {
    method: &'static str,
    /// The end of the path.
    path: &'static str,
    reached: oneshot::Sender<()>,
    released: oneshot::Receiver<()>,
}

/// A request that the stub holds before it looks at it, until this drops.
pub struct HeldRequest {
    reached: Option<oneshot::Receiver<()>>,
    _release: oneshot::Sender<()>,
}

impl HeldRequest {
    /// Wait until the request has come, which fails the test when none does.
    pub async fn reached(&mut self) {
        let reached = self.reached.take().unwrap();
        tokio::time::timeout(REACHED_TIMEOUT, reached)
            .await
            .unwrap()
            .unwrap();
    }
}

/// The answers that the stub holds back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    None,
    Reads,
    All,
}

pub struct StripeStub {
    url: String,
    state: Arc<Mutex<StubState>>,
    /// The answers that wait to be released.
    held: watch::Sender<Held>,
    _server: JoinSet<()>,
}

impl StripeStub {
    pub async fn new(objects: StubObjects) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(StubState {
            objects,
            ..StubState::default()
        }));
        let (held, holds) = watch::channel(Held::None);
        let mut server = JoinSet::new();
        let shared = Arc::clone(&state);
        server.spawn(async move {
            // Each connection is on its own, so an answer held back holds up no other.
            let mut connections = JoinSet::new();
            while let Ok((stream, _)) = listener.accept().await {
                connections.spawn(serve(stream, Arc::clone(&shared), holds.clone()));
            }
        });
        Self {
            url,
            state,
            held,
            _server: server,
        }
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn requests(&self) -> Vec<StubRequest> {
        self.state.lock().unwrap().requests.clone()
    }

    /// The subscription as the stub now holds it.
    pub fn subscription(&self, id: &str) -> Value {
        self.state.lock().unwrap().objects.subscriptions[id].clone()
    }

    /// Hold every answer back for `delay`, as a Stripe that stalls does.
    pub fn delay(&self, delay: Duration) {
        self.state.lock().unwrap().delay = Some(delay);
    }

    /// Answer every request with `status` and `body` from now on, but for one with the idempotency
    /// key of an earlier one.
    pub fn answer_all(&self, status: u16, body: &Value) {
        self.state.lock().unwrap().answer = Some((status, body.to_string()));
    }

    /// Close the connection of every request without an answer from now on. The stub keeps its
    /// port, which another test's server could take from a stub that is gone.
    pub fn hang_up(&self) {
        self.state.lock().unwrap().is_hung_up = true;
    }

    /// Hold every answer back until [`release`](Self::release).
    pub fn hold(&self) {
        self.held.send_replace(Held::All);
    }

    /// Hold the answer to every read back until [`release`](Self::release), and answer the rest.
    pub fn hold_reads(&self) {
        self.held.send_replace(Held::Reads);
    }

    /// Send the answers held back, and those to come at once.
    pub fn release(&self) {
        self.held.send_replace(Held::None);
    }

    /// Hold the next request with `method` whose path ends with `path`, before it changes anything.
    /// The stub answers every other request meanwhile.
    pub fn hold_request(&self, method: &'static str, path: &'static str) -> HeldRequest {
        let (reached, is_reached) = oneshot::channel();
        let (release, released) = oneshot::channel();
        self.state.lock().unwrap().hold = Some(Hold {
            method,
            path,
            reached,
            released,
        });
        HeldRequest {
            reached: Some(is_reached),
            _release: release,
        }
    }

    /// Answer each request with this method and path with an error of this status from now on, or
    /// none.
    pub fn set_broken(&self, broken: Option<(&'static str, &'static str, u16)>) {
        self.state.lock().unwrap().broken = broken;
    }

    /// The checkout session as the stub now holds it.
    pub fn session(&self, id: &str) -> Value {
        self.state.lock().unwrap().objects.sessions[id].clone()
    }

    /// Pay an open checkout session, which makes the subscription that it returns.
    pub fn pay(&self, session: &str) -> String {
        let objects = &mut self.state.lock().unwrap().objects;
        let paid = objects.sessions.get_mut(session).unwrap();
        assert_eq!(paid["status"], "open", "{paid}");
        let id = format!("sub_of_{session}");
        paid["status"] = json!("complete");
        paid["payment_status"] = json!("paid");
        paid["url"] = Value::Null;
        paid["subscription"] = json!(id);
        let organization = paid["subscription_data"]["metadata"]["organization"]
            .as_str()
            .unwrap();
        let mut subscription = cloud_plan(&id, "active", pro_item(), organization);
        subscription["customer"] = objects.customers[paid["customer"].as_str().unwrap()].clone();
        objects.subscriptions.insert(id.clone(), subscription);
        id
    }

    /// Let an open checkout session reach its end.
    pub fn run_out(&self, session: &str) {
        let objects = &mut self.state.lock().unwrap().objects;
        let ended = objects.sessions.get_mut(session).unwrap();
        assert_eq!(ended["status"], "open", "{ended}");
        close(ended);
    }

    /// Hold `subscription` in place of the one with its id, as Stripe does after a renewal or
    /// an edit.
    pub fn set_subscription(&self, subscription: Value) {
        let id = subscription["id"].as_str().unwrap().to_owned();
        self.state
            .lock()
            .unwrap()
            .objects
            .subscriptions
            .insert(id, subscription);
    }

    /// Hold the checkout `session` in place of the one with its id.
    pub fn set_session(&self, session: Value) {
        let id = session["id"].as_str().unwrap().to_owned();
        self.state
            .lock()
            .unwrap()
            .objects
            .sessions
            .insert(id, session);
    }
}

/// Answer the 1 request of a connection, beside those of every other one.
async fn serve(
    mut stream: TcpStream,
    state: Arc<Mutex<StubState>>,
    mut holds: watch::Receiver<Held>,
) {
    let Some(request) = read_request(&mut stream).await else {
        return;
    };
    if state.lock().unwrap().is_hung_up {
        return;
    }
    let replayed = state.lock().unwrap().replay(&request);
    if let Some((status, body)) = replayed {
        state.lock().unwrap().requests.push(request);
        return respond(stream, status, &body).await;
    }
    let hold = state
        .lock()
        .unwrap()
        .hold
        .take_if(|hold| hold.method == request.method && request.path.ends_with(hold.path));
    if let Some(hold) = hold {
        hold.reached.send(()).unwrap();
        // The test lets it go by a drop
        hold.released.await.unwrap_err();
    }
    let is_read = request.method == "GET";
    let (status, body, delay) = {
        let mut state = state.lock().unwrap();
        let broken = state
            .broken
            .filter(|(method, path, _)| *method == request.method && *path == request.path);
        let (status, body) = if let Some((_, _, status)) = broken {
            error(status, "api_error", "Stripe is broken")
        } else if let Some(answer) = &state.answer {
            answer.clone()
        } else {
            answer(&mut state.objects, &request)
        };
        if let Some(key) = &request.idempotency_key {
            state.keyed.get_mut(key).unwrap().answer = Some((status, body.clone()));
        }
        state.requests.push(request);
        (status, body, state.delay)
    };
    if let Some(delay) = delay {
        tokio::time::sleep(delay).await;
    }
    let is_free = |held: &Held| match held {
        Held::None => true,
        Held::Reads => !is_read,
        Held::All => false,
    };
    if holds.wait_for(is_free).await.is_err() {
        return;
    }
    respond(stream, status, &body).await;
}

async fn respond(mut stream: TcpStream, status: u16, body: &str) {
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n{body}",
        reason = if status == 200 { "OK" } else { "Error" },
        length = body.len(),
    );
    stream
        .write_all(response.as_bytes())
        .await
        .unwrap_or_default();
    stream.shutdown().await.unwrap_or_default();
}

/// The products as a biller for the stub holds them, with prices for a checkout that no
/// subscription of the stub has, so nothing read from one can come from the configuration.
pub(crate) fn products() -> Products {
    let product = |id: &str, price: &str| Product {
        id: ProductId::from(id),
        metered: HashMap::from([(DEFAULT_PRICE_NAME.to_owned(), configured_price(price, id))]),
    };
    Products {
        pro: product(PRO_PRODUCT, "price_pro_configured"),
        enterprise: ProductId::from(ENTERPRISE_PRODUCT),
        bare_metal: product(BARE_METAL_PRODUCT, "price_bare_metal_configured"),
    }
}

/// A price on `product` as a biller holds it.
pub(crate) fn configured_price(id: &str, product: &str) -> Price {
    Price {
        active: false,
        billing_scheme: PriceBillingScheme::PerUnit,
        created: 0,
        currency: Currency::USD,
        currency_options: None,
        custom_unit_amount: None,
        id: id.into(),
        livemode: false,
        lookup_key: None,
        metadata: HashMap::new(),
        nickname: None,
        product: Expandable::Id(ProductId::from(product)),
        recurring: None,
        tax_behavior: None,
        tiers: None,
        tiers_mode: None,
        transform_quantity: None,
        type_: PriceType::Recurring,
        unit_amount: Some(100),
        unit_amount_decimal: None,
    }
}

fn answer(objects: &mut StubObjects, request: &StubRequest) -> (u16, String) {
    let expand = request.expand();
    let segments: Vec<&str> = request.path.trim_matches('/').split('/').collect();
    match (request.method.as_str(), segments.as_slice()) {
        ("GET", ["v1", "subscriptions", id]) => objects.subscriptions.get(*id).map_or_else(
            || missing("subscription", id),
            |subscription| found(&collapse_subscription(subscription.clone(), &expand, "")),
        ),
        ("POST", ["v1", "subscriptions", id]) => {
            let Some(subscription) = objects.subscriptions.get_mut(*id) else {
                return missing("subscription", id);
            };
            // Stripe schedules no end for a subscription that has ended.
            if subscription["status"] == "canceled"
                && request
                    .form
                    .iter()
                    .any(|(key, _)| key == "cancel_at_period_end")
            {
                return missing("subscription", id);
            }
            for (key, value) in &request.form {
                if let Some(key) = key
                    .strip_prefix("metadata[")
                    .and_then(|key| key.strip_suffix(']'))
                {
                    subscription["metadata"][key] = json!(value);
                } else if key == "cancel_at_period_end" {
                    subscription["cancel_at_period_end"] = json!(value == "true");
                }
            }
            found(&collapse_subscription(subscription.clone(), &expand, ""))
        },
        ("DELETE", ["v1", "subscriptions", id]) => {
            let Some(subscription) = objects.subscriptions.get_mut(*id) else {
                return missing("subscription", id);
            };
            // Stripe cancels a subscription once.
            if subscription["status"] == "canceled" {
                return missing("subscription", id);
            }
            subscription["status"] = json!("canceled");
            found(&collapse_subscription(subscription.clone(), &expand, ""))
        },
        ("GET", ["v1", "customers"]) => {
            let customers = customers(objects, request.query_value("email"));
            found(&list(&request.path, &customers))
        },
        ("GET", ["v1", "subscriptions"]) => {
            let customer = request.query_value("customer");
            let subscriptions = objects
                .subscriptions
                .values()
                .filter(|subscription| subscription["customer"]["id"].as_str() == customer)
                .map(|subscription| collapse_subscription(subscription.clone(), &expand, "data."))
                .collect::<Vec<_>>();
            found(&list(&request.path, &subscriptions))
        },
        ("POST", ["v1", "billing", "meter_events"]) => found(&meter_event(&request.form)),
        ("POST", ["v1", "customers"]) => {
            let id = format!("cus_stub_{}", objects.customers.len() + 1);
            let made = new_customer(&id, &request.form);
            objects.customers.insert(id, made.clone());
            found(&made)
        },
        ("POST", ["v1", "checkout", "sessions"]) => {
            let id = format!("cs_stub_{}", objects.sessions.len() + 1);
            let made = new_session(&id, &request.form);
            objects.sessions.insert(id, made.clone());
            found(&made)
        },
        ("POST", ["v1", "checkout", "sessions", id, "expire"]) => {
            let Some(session) = objects.sessions.get_mut(*id) else {
                return missing("checkout session", id);
            };
            if session["status"] != "open" {
                return error(
                    400,
                    "invalid_request_error",
                    "Only Checkout Sessions with a status in [\"open\"] can be expired.",
                );
            }
            close(session);
            found(session)
        },
        ("GET", ["v1", "checkout", "sessions", id]) => {
            let Some(session) = objects.sessions.get(*id) else {
                return missing("checkout session", id);
            };
            let mut session = session.clone();
            let subscription_id = session["subscription"].as_str().unwrap_or_default();
            if expand.iter().any(|path| path == "subscription")
                && let Some(subscription) = objects.subscriptions.get(subscription_id)
            {
                session["subscription"] =
                    collapse_subscription(subscription.clone(), &expand, "subscription.");
            }
            found(&session)
        },
        _ => missing("resource", &request.path),
    }
}

/// The customers with this email, those of the subscriptions included.
fn customers(objects: &StubObjects, email: Option<&str>) -> Vec<Value> {
    let mut customers: Vec<Value> = Vec::new();
    let subscribed = objects.subscriptions.values().map(|sub| &sub["customer"]);
    for customer in objects.customers.values().chain(subscribed) {
        let mut customer = customer.clone();
        let is_listed = customers
            .iter()
            .any(|listed| listed["id"] == customer["id"]);
        if !is_listed && customer["email"].as_str() == email {
            collapse(&mut customer["invoice_settings"]["default_payment_method"]);
            customers.push(customer);
        }
    }
    customers
}

/// A subscription with every field that `expand` (under `prefix`) does not name collapsed
/// to its id, and the item prices without their tiers unless the tiers are expanded.
fn collapse_subscription(mut subscription: Value, expand: &[String], prefix: &str) -> Value {
    let expanded = |path: &str| expand.iter().any(|e| e == &format!("{prefix}{path}"));
    if !expanded("customer.invoice_settings.default_payment_method") {
        collapse(&mut subscription["customer"]["invoice_settings"]["default_payment_method"]);
    }
    if !(expanded("customer") || expanded("customer.invoice_settings.default_payment_method")) {
        collapse(&mut subscription["customer"]);
    }
    if !expanded("default_payment_method") {
        collapse(&mut subscription["default_payment_method"]);
    }
    if !expanded("items.data.price.tiers")
        && let Some(items) = subscription["items"]["data"].as_array_mut()
    {
        for item in items {
            if let Some(price) = item["price"].as_object_mut() {
                price.remove("tiers");
            }
        }
    }
    subscription
}

fn form_value<'f>(form: &'f [(String, String)], name: &str) -> Option<&'f str> {
    form.iter()
        .find_map(|(key, value)| (key == name).then_some(value.as_str()))
}

/// The customer that `form` creates.
fn new_customer(id: &str, form: &[(String, String)]) -> Value {
    let field = |name| json!(form_value(form, name));
    let mut made = customer(&json!({ "uuid": field("metadata[uuid]") }), None);
    made["id"] = json!(id);
    made["name"] = field("name");
    made["email"] = field("email");
    made
}

/// The open checkout session that `form` creates, with what it says of the subscription, which a
/// payment makes.
fn new_session(id: &str, form: &[(String, String)]) -> Value {
    let field = |name| form_value(form, name);
    let mut made = session(id, "");
    made["status"] = json!("open");
    made["payment_status"] = json!("unpaid");
    made["subscription"] = Value::Null;
    made["url"] = json!(format!("https://checkout.stripe.com/c/pay/{id}"));
    for name in ["customer", "success_url", "cancel_url"] {
        made[name] = json!(field(name));
    }
    if let Some(expires_at) = field("expires_at") {
        made["expires_at"] = json!(expires_at.parse::<i64>().unwrap());
    }
    made["subscription_data"]["metadata"]["organization"] =
        json!(field("subscription_data[metadata][organization]"));
    made
}

/// End a checkout session that nobody paid.
fn close(session: &mut Value) {
    session["status"] = json!("expired");
    session["url"] = Value::Null;
}

/// The meter event that `form` creates, as Stripe answers it.
fn meter_event(form: &[(String, String)]) -> Value {
    let field = |name: &str| form_value(form, name);
    let payload: serde_json::Map<String, Value> = form
        .iter()
        .filter_map(|(key, value)| {
            let key = key.strip_prefix("payload[")?.strip_suffix(']')?;
            Some((key.to_owned(), json!(value)))
        })
        .collect();
    json!({
        "object": "billing.meter_event",
        "created": NOW,
        "event_name": field("event_name"),
        "identifier": "mev_stub",
        "livemode": false,
        "payload": payload,
        "timestamp": field("timestamp")
            .and_then(|timestamp| timestamp.parse::<i64>().ok())
            .unwrap_or(NOW),
    })
}

fn collapse(field: &mut Value) {
    if let Some(id) = field.get("id").cloned() {
        *field = id;
    }
}

/// The only page of a list at `path`.
fn list(path: &str, data: &[Value]) -> Value {
    json!({ "object": "list", "data": data, "has_more": false, "url": path })
}

fn found(value: &Value) -> (u16, String) {
    (200, value.to_string())
}

fn error(status: u16, kind: &str, message: &str) -> (u16, String) {
    (
        status,
        json!({ "error": { "type": kind, "message": message } }).to_string(),
    )
}

fn missing(kind: &str, id: &str) -> (u16, String) {
    (
        404,
        json!({
            "error": {
                "type": "invalid_request_error",
                "code": "resource_missing",
                "message": format!("No such {kind}: '{id}'"),
            }
        })
        .to_string(),
    )
}

async fn read_request(stream: &mut TcpStream) -> Option<StubRequest> {
    let mut buffer = Vec::new();
    let mut chunk = [0; 4096];
    let head_end = loop {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break end + 4;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let header = |wanted: &str| {
        head.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case(wanted)
                .then(|| value.trim().to_owned())
        })
    };
    let length = header("content-length")
        .and_then(|length| length.parse::<usize>().ok())
        .unwrap_or_default();
    while buffer.len() < head_end + length {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let body = String::from_utf8_lossy(&buffer[head_end..head_end + length]).into_owned();
    let mut start = head.lines().next()?.split(' ');
    let method = start.next()?.to_owned();
    let target = start.next()?;
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    Some(StubRequest {
        method,
        path: path.to_owned(),
        query: pairs(query),
        form: pairs(&body),
        idempotency_key: header("idempotency-key"),
    })
}

fn pairs(encoded: &str) -> Vec<(String, String)> {
    encoded
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            (decode(key), decode(value))
        })
        .collect()
}

fn decode(encoded: &str) -> String {
    let bytes = encoded.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' => {
                if let Some(byte) = bytes
                    .get(index + 1..index + 3)
                    .and_then(|hex| std::str::from_utf8(hex).ok())
                    .and_then(|hex| u8::from_str_radix(hex, 16).ok())
                {
                    decoded.push(byte);
                    index += 3;
                    continue;
                }
                decoded.push(b'%');
            },
            b'+' => decoded.push(b' '),
            byte => decoded.push(byte),
        }
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

pub const PRO_PRODUCT: &str = "prod_pro";
pub const ENTERPRISE_PRODUCT: &str = "prod_enterprise";
pub const BARE_METAL_PRODUCT: &str = "prod_bare_metal";
/// A Stripe timestamp inside the current period of every fixture.
pub const NOW: i64 = 1_790_000_000;
/// Seconds in a day.
pub const DAY: i64 = 86_400;

/// A per unit price of `unit_amount_decimal` cents on `product`, billed every month, with the
/// whole cent `unit_amount` that Stripe sets beside it when there is one.
pub fn price(id: &str, product: &str, unit_amount_decimal: &str) -> Value {
    json!({
        "id": id,
        "object": "price",
        "active": true,
        "billing_scheme": "per_unit",
        "created": NOW,
        "currency": "usd",
        "livemode": false,
        "metadata": {},
        "product": product,
        "recurring": recurring("month", 1),
        "type": "recurring",
        "unit_amount": unit_amount_decimal.parse::<i64>().ok(),
        "unit_amount_decimal": unit_amount_decimal,
    })
}

/// `price`, billed every `interval_count` of `interval` in place of every month.
pub fn billed_every(mut price: Value, interval: &str, interval_count: u64) -> Value {
    price["recurring"] = recurring(interval, interval_count);
    price
}

/// `price`, billed once a year, as a Self-Hosted deal is.
pub fn yearly(price: Value) -> Value {
    billed_every(price, "year", 1)
}

/// The `recurring` field of a price that Stripe bills every `interval_count` of `interval`.
fn recurring(interval: &str, interval_count: u64) -> Value {
    json!({
        "interval": interval,
        "interval_count": interval_count,
        "usage_type": "metered",
    })
}

/// A tiered price on `product`, in `tiers_mode`, billed every month.
pub fn tiered_price(id: &str, product: &str, tiers_mode: &str, tiers: &Value) -> Value {
    json!({
        "id": id,
        "object": "price",
        "active": true,
        "billing_scheme": "tiered",
        "created": NOW,
        "currency": "usd",
        "livemode": false,
        "metadata": {},
        "product": product,
        "recurring": recurring("month", 1),
        "type": "recurring",
        "tiers_mode": tiers_mode,
        "tiers": tiers,
    })
}

/// The bare metal item at two dollars an hour, in cents per minute.
pub fn bare_metal_item() -> Value {
    item(&price(
        "price_bare_metal",
        BARE_METAL_PRODUCT,
        "3.3333333333",
    ))
}

/// A deal of 1,000 series for $2,500 a month, then $0.40 a series.
pub fn deal_item() -> Value {
    item(&tiered_price(
        "price_deal",
        ENTERPRISE_PRODUCT,
        "graduated",
        &json!([
            { "up_to": 1_000, "flat_amount": 250_000 },
            { "up_to": null, "unit_amount": 40 },
        ]),
    ))
}

pub fn pro_item() -> Value {
    item(&tiered_price(
        "price_pro",
        PRO_PRODUCT,
        "volume",
        &json!([
            { "up_to": 250, "flat_amount": 10_000 },
            { "up_to": null, "flat_amount": 0 },
        ]),
    ))
}

/// Pro's own tiers: a flat price up to 250, 375, and 500 series, and one for each series above.
pub fn pro_tiers_item() -> Value {
    item(&tiered_price(
        "price_pro",
        PRO_PRODUCT,
        "volume",
        &json!([
            { "up_to": 250, "flat_amount": 10_000 },
            { "up_to": 375, "flat_amount": 15_000 },
            { "up_to": 500, "flat_amount": 20_000 },
            { "up_to": null, "unit_amount": 40 },
        ]),
    ))
}

/// A Bencher Cloud plan as an attach leaves it: `plan_item` and the bare metal item, charged
/// to a card, for the organization `organization` names.
pub fn cloud_plan(id: &str, status: &str, plan_item: Value, organization: &str) -> Value {
    subscription(
        id,
        status,
        "charge_automatically",
        vec![plan_item, bare_metal_item()],
        json!({ "organization": organization }),
        customer(
            &json!({ "uuid": "00000000-0000-4000-8000-000000000001" }),
            Some(&card("pm_card")),
        ),
        Some(card("pm_card")),
    )
}

/// A Self-Hosted deal for 500 Benchmark Series, a flat fee a year on the Enterprise product, billed
/// by invoice to a customer that staff made in Stripe, for the organization `organization` names.
pub fn self_hosted_deal(id: &str, status: &str, organization: &str) -> Value {
    subscription(
        id,
        status,
        "send_invoice",
        vec![item(&yearly(price(
            "price_self_hosted",
            ENTERPRISE_PRODUCT,
            "1200000",
        )))],
        json!({ "organization": organization, "series": "500" }),
        customer(&json!({}), None),
        None,
    )
}

/// An item for `price`, in a current period from a day before [`NOW`] to a day after it.
pub fn item(price: &Value) -> Value {
    item_in(price, NOW - DAY, NOW + DAY)
}

/// An item for `price`, in a current period from `start` to `end`.
pub fn item_in(price: &Value, start: i64, end: i64) -> Value {
    let id = format!("si_{}", price["id"].as_str().unwrap_or_default());
    json!({
        "id": id,
        "object": "subscription_item",
        "created": NOW,
        "current_period_start": start,
        "current_period_end": end,
        "discounts": [],
        "metadata": {},
        "plan": {
            "id": price["id"],
            "object": "plan",
            "active": true,
            "billing_scheme": price["billing_scheme"],
            "created": NOW,
            "currency": "usd",
            "interval": price["recurring"]["interval"],
            "interval_count": price["recurring"]["interval_count"],
            "livemode": false,
            "usage_type": "metered",
        },
        "price": price,
        "subscription": "sub_stub",
    })
}

/// A customer with `metadata`, whose invoices default to `payment_method` when given.
pub fn customer(metadata: &Value, payment_method: Option<&Value>) -> Value {
    json!({
        "id": "cus_stub",
        "object": "customer",
        "created": NOW,
        "livemode": false,
        "metadata": metadata,
        "name": "Muriel Bagge",
        "email": "muriel@nowhere.example",
        "invoice_settings": { "default_payment_method": payment_method },
    })
}

pub fn card(id: &str) -> Value {
    json!({
        "id": id,
        "object": "payment_method",
        "billing_details": {},
        "created": NOW,
        "livemode": false,
        "type": "card",
        "card": {
            "brand": "visa",
            "exp_month": 8,
            "exp_year": 2028,
            "funding": "credit",
            "last4": "4242",
        },
    })
}

pub fn bank_account(id: &str) -> Value {
    json!({
        "id": id,
        "object": "payment_method",
        "billing_details": {},
        "created": NOW,
        "livemode": false,
        "type": "us_bank_account",
    })
}

/// A subscription with `items`, `metadata`, and `customer`, with `payment_method` as its
/// own default payment method when given.
pub fn subscription(
    id: &str,
    status: &str,
    collection_method: &str,
    items: Vec<Value>,
    metadata: Value,
    customer: Value,
    payment_method: Option<Value>,
) -> Value {
    let mut subscription = json!({
        "id": id,
        "object": "subscription",
        "automatic_tax": { "enabled": false },
        "billing_cycle_anchor": NOW - DAY,
        "billing_mode": { "type": "classic" },
        "billing_schedules": [],
        "cancel_at_period_end": false,
        "collection_method": collection_method,
        "created": NOW - DAY,
        "currency": "usd",
        "discounts": [],
        "invoice_settings": { "issuer": { "type": "self" } },
        "items": {
            "object": "list",
            "has_more": false,
            "url": format!("/v1/subscription_items?subscription={id}"),
        },
        "livemode": false,
        "start_date": NOW - DAY,
        "status": status,
    });
    subscription["customer"] = customer;
    subscription["default_payment_method"] = payment_method.unwrap_or_default();
    subscription["items"]["data"] = Value::Array(items);
    subscription["metadata"] = metadata;
    subscription
}

/// A checkout session that was paid, which made `subscription`.
pub fn session(id: &str, subscription: &str) -> Value {
    json!({
        "id": id,
        "object": "checkout.session",
        "automatic_tax": { "enabled": false },
        "created": NOW,
        "custom_fields": [],
        "custom_text": {},
        "expires_at": NOW + DAY,
        "livemode": false,
        "mode": "subscription",
        "payment_method_types": ["card"],
        "payment_status": "paid",
        "shipping_options": [],
        "status": "complete",
        "subscription": subscription,
    })
}
