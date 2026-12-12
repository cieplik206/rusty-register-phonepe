//! A stand-in for PhonePe's Standard Checkout v2 API, answering the plugin's HTTP client through
//! `client::fake()`. It checks the OAuth form and the `O-Bearer` token, keeps the orders it opened
//! by merchant order id, and lets a test play the shopper (pay, fail), lose an answer or refuse a
//! request.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use laravel::http::Method;
use laravel::http::client::{self, FakeHandler, HttpFake, Request};
use serde_json::{Value, json};

pub const API: &str = "https://phonepe.test/apis/pg";
pub const AUTH: &str = "https://phonepe.test/apis/identity-manager/v1/oauth/token";
pub const CLIENT_ID: &str = "TEST-CLIENT-ID";
pub const CLIENT_SECRET: &str = "test-client-secret";
pub const MERCHANT_ID: &str = "TESTMERCHANT";
pub const TOKEN: &str = "test-access-token";

#[derive(Clone, Debug)]
pub struct PhonePeOrder {
    pub merchant_order_id: String,
    pub order_id: String,
    pub amount: i64,
    pub udf1: String,
    pub state: String,
    pub transaction_id: Option<String>,
    /// What the status answers in place of the truth, for tampering tests.
    pub status_override: Option<Value>,
}

#[derive(Default)]
struct State {
    orders: Vec<PhonePeOrder>,
    tokens_issued: usize,
    pay_requests: Vec<Value>,
    status_requests: usize,
    /// The next pay request is carried out and its answer lost.
    lose_next_answer: bool,
    /// The next pay request never reaches PhonePe.
    drop_next_request: bool,
    /// The next pay request is refused with this status.
    refuse_next: Option<u16>,
    /// Status requests fail to connect.
    status_down: bool,
}

#[derive(Clone, Default)]
pub struct Mock {
    state: Arc<Mutex<State>>,
}

impl Mock {
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The fake the application's HTTP client answers from; keep it alive for the test.
    pub fn install(&self) -> HttpFake {
        let token = self.clone();
        let pay = self.clone();
        let status = self.clone();

        client::fake()
            .with(
                "phonepe.test/apis/identity-manager/v1/oauth/token",
                move |request: &Request| token.token(request),
            )
            .with("phonepe.test/apis/pg/checkout/v2/pay", move |request: &Request| {
                pay.pay(request)
            })
            .with("phonepe.test/apis/pg/checkout/v2/order/*", move |request: &Request| {
                status.status(request)
            })
            .prevent_stray_requests()
    }

    fn token(&self, request: &Request) -> FakeHandler {
        let form = request.data();
        if request.method() != Method::POST
            || form["client_id"] != CLIENT_ID
            || form["client_secret"] != CLIENT_SECRET
            || form["client_version"] != "1"
            || form["grant_type"] != "client_credentials"
        {
            return client::response()
                .status(401)
                .json(json!({ "code": "UNAUTHORIZED" }))
                .into();
        }

        self.state().tokens_issued += 1;
        let expires_at = laravel::now().timestamp().as_second() + 3600;

        client::response()
            .json(json!({ "access_token": TOKEN, "token_type": "O-Bearer", "expires_at": expires_at }))
            .into()
    }

    fn authorized(request: &Request) -> bool {
        request.has_header("authorization", &format!("O-Bearer {TOKEN}"))
    }

    fn pay(&self, request: &Request) -> FakeHandler {
        if !Self::authorized(request) {
            return client::response()
                .status(401)
                .json(json!({ "code": "UNAUTHORIZED" }))
                .into();
        }

        let body = request.data();
        let mut state = self.state();
        state.pay_requests.push(body.clone());

        if std::mem::take(&mut state.drop_next_request) {
            return client::failed_connection();
        }

        if let Some(status) = state.refuse_next.take() {
            return client::response()
                .status(status)
                .json(json!({ "code": "BAD_REQUEST", "message": "refused" }))
                .into();
        }

        let merchant_order_id = body["merchantOrderId"].as_str().unwrap_or_default().to_owned();
        let amount = body["amount"].as_i64().unwrap_or_default();

        if amount < 100 || body["paymentFlow"]["type"] != "PG_CHECKOUT" || merchant_order_id.is_empty() {
            return client::response()
                .status(400)
                .json(json!({ "code": "BAD_REQUEST" }))
                .into();
        }

        if state
            .orders
            .iter()
            .any(|order| order.merchant_order_id == merchant_order_id)
        {
            return client::response()
                .status(400)
                .json(json!({ "code": "DUPLICATE_ORDER" }))
                .into();
        }

        let order_id = format!("OMO{:06}", state.orders.len() + 1);
        state.orders.push(PhonePeOrder {
            merchant_order_id: merchant_order_id.clone(),
            order_id: order_id.clone(),
            amount,
            udf1: body["metaInfo"]["udf1"].as_str().unwrap_or_default().to_owned(),
            state: "PENDING".into(),
            transaction_id: None,
            status_override: None,
        });

        if std::mem::take(&mut state.lose_next_answer) {
            return client::failed_connection();
        }

        client::response()
            .json(json!({
                "orderId": order_id,
                "state": "PENDING",
                "expireAt": (laravel::now().timestamp().as_second() + 1200) * 1000,
                "redirectUrl": format!("https://mercury.phonepe.test/transact/{order_id}"),
            }))
            .into()
    }

    fn status(&self, request: &Request) -> FakeHandler {
        if !Self::authorized(request) {
            return client::response()
                .status(401)
                .json(json!({ "code": "UNAUTHORIZED" }))
                .into();
        }

        let mut state = self.state();
        state.status_requests += 1;

        if state.status_down {
            return client::failed_connection();
        }

        let path = request.url().split('?').next().unwrap_or_default().to_owned();
        let merchant_order_id = path
            .trim_end_matches("/status")
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned();

        let Some(order) = state
            .orders
            .iter()
            .find(|order| order.merchant_order_id == merchant_order_id)
        else {
            return client::response()
                .status(404)
                .json(json!({ "code": "ORDER_NOT_FOUND" }))
                .into();
        };

        if let Some(answer) = &order.status_override {
            return client::response().json(answer.clone()).into();
        }

        client::response().json(Self::status_body(order)).into()
    }

    pub fn status_body(order: &PhonePeOrder) -> Value {
        let details = match order.state.as_str() {
            "COMPLETED" => json!([{
                "paymentMode": "UPI_QR",
                "transactionId": order.transaction_id,
                "timestamp": 1_765_000_000_000_i64,
                "amount": order.amount,
                "state": "COMPLETED",
            }]),
            "FAILED" => json!([{
                "paymentMode": "UPI_INTENT",
                "transactionId": format!("F{}", order.order_id),
                "amount": order.amount,
                "state": "FAILED",
                "errorCode": "TXN_AUTO_FAILED",
            }]),
            _ => json!([]),
        };

        json!({
            "orderId": order.order_id,
            "state": order.state,
            "amount": order.amount,
            "expireAt": 1_765_000_000_000_i64,
            "metaInfo": { "udf1": order.udf1 },
            "paymentDetails": details,
        })
    }

    /// The shopper pays the order on PhonePe.
    pub fn pay_order(&self, merchant_order_id: &str) -> PhonePeOrder {
        let mut state = self.state();
        let order = state
            .orders
            .iter_mut()
            .find(|order| order.merchant_order_id == merchant_order_id)
            .expect("PhonePe holds the order");
        order.state = "COMPLETED".into();
        order.transaction_id = Some(format!("T{}", order.order_id));
        order.clone()
    }

    /// The order ends unpaid (the shopper gave up, or it expired).
    pub fn fail_order(&self, merchant_order_id: &str) {
        let mut state = self.state();
        let order = state
            .orders
            .iter_mut()
            .find(|order| order.merchant_order_id == merchant_order_id)
            .expect("PhonePe holds the order");
        order.state = "FAILED".into();
    }

    /// The status of the order answers `answer` instead of the truth.
    pub fn tamper_status(&self, merchant_order_id: &str, answer: Value) {
        let mut state = self.state();
        let order = state
            .orders
            .iter_mut()
            .find(|order| order.merchant_order_id == merchant_order_id)
            .expect("PhonePe holds the order");
        order.status_override = Some(answer);
    }

    pub fn order(&self, merchant_order_id: &str) -> PhonePeOrder {
        self.state()
            .orders
            .iter()
            .find(|order| order.merchant_order_id == merchant_order_id)
            .cloned()
            .expect("PhonePe holds the order")
    }

    pub fn orders(&self) -> Vec<PhonePeOrder> {
        self.state().orders.clone()
    }

    pub fn pay_requests(&self) -> Vec<Value> {
        self.state().pay_requests.clone()
    }

    pub fn status_requests(&self) -> usize {
        self.state().status_requests
    }

    pub fn tokens_issued(&self) -> usize {
        self.state().tokens_issued
    }

    pub fn lose_next_answer(&self) {
        self.state().lose_next_answer = true;
    }

    pub fn drop_next_request(&self) {
        self.state().drop_next_request = true;
    }

    pub fn refuse_next(&self, status: u16) {
        self.state().refuse_next = Some(status);
    }

    pub fn status_down(&self, down: bool) {
        self.state().status_down = down;
    }
}
