//! PhonePe's Standard Checkout v2 API: the OAuth token, `POST /checkout/v2/pay` and
//! `GET /checkout/v2/order/{merchantOrderId}/status`.
//!
//! Every answer is sorted into what the caller can rely on: a usable answer, a refusal that
//! resending cannot change, or no answer at all, after which the request may or may not have been
//! carried out and only the order status can tell.

use laravel::http::client;
use laravel::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::{Credentials, Settings};

/// Why a request to PhonePe gave no answer the plugin can use.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// No credentials for the channel.
    #[error("PhonePe is not configured.")]
    NotConfigured,
    /// PhonePe refused the request; sending it again cannot succeed.
    #[error("PhonePe refused the request with HTTP {status} ({code}).")]
    Refused { status: u16, code: String },
    /// PhonePe knows no order under the merchant order id.
    #[error("PhonePe knows no such order.")]
    NotFound,
    /// No answer, or one that says nothing: the request may have been carried out.
    #[error("PhonePe's answer is unknown: {0}")]
    Uncertain(String),
}

/// The payment PhonePe opened: its own order id and where the shopper pays.
#[derive(Clone, Debug)]
pub struct CreatedOrder {
    pub order_id: String,
    pub state: String,
    pub redirect_url: String,
    /// Milliseconds since the epoch.
    pub expire_at: Option<i64>,
}

/// One attempt to pay a PhonePe order.
#[derive(Clone, Debug, Deserialize)]
pub struct PaymentDetail {
    #[serde(rename = "transactionId", default)]
    pub transaction_id: Option<String>,
    #[serde(rename = "paymentMode", default)]
    pub payment_mode: Option<String>,
    #[serde(default)]
    pub amount: Option<i64>,
    #[serde(default)]
    pub state: Option<String>,
}

/// The status of a PhonePe order, with the body as PhonePe sent it.
#[derive(Clone, Debug)]
pub struct OrderStatus {
    pub order_id: Option<String>,
    pub state: String,
    pub amount: Option<i64>,
    pub currency: Option<String>,
    pub udf1: Option<String>,
    pub payment_details: Vec<PaymentDetail>,
    pub raw: Value,
}

impl OrderStatus {
    pub fn from_value(raw: Value) -> Result<Self, ApiError> {
        let state = raw["state"]
            .as_str()
            .map(str::to_ascii_uppercase)
            .ok_or_else(|| ApiError::Uncertain("the status holds no state".into()))?;

        Ok(Self {
            order_id: text(&raw["orderId"]),
            state,
            amount: integer(&raw["amount"]),
            currency: text(&raw["currency"]),
            udf1: text(&raw["metaInfo"]["udf1"]),
            payment_details: serde_json::from_value(raw["paymentDetails"].clone()).unwrap_or_default(),
            raw,
        })
    }

    /// The completed payment of the order, when PhonePe names one.
    pub fn completed_payment(&self) -> Option<&PaymentDetail> {
        self.payment_details.iter().rev().find(|detail| {
            detail.state.as_deref().map(str::to_ascii_uppercase).as_deref() == Some("COMPLETED")
                && detail.transaction_id.as_deref().is_some_and(|id| !id.is_empty())
        })
    }
}

/// What the plugin asks PhonePe to open.
#[derive(Clone, Debug)]
pub struct NewOrder {
    pub merchant_order_id: String,
    pub amount: i64,
    pub expire_after: i64,
    pub message: String,
    pub redirect_url: String,
    pub reference: String,
    pub order_number: String,
}

impl NewOrder {
    /// The body of `POST /checkout/v2/pay`.
    pub fn body(&self) -> Value {
        json!({
            "merchantOrderId": self.merchant_order_id,
            "amount": self.amount,
            "expireAfter": self.expire_after,
            "metaInfo": {
                "udf1": self.reference,
                "udf2": self.order_number,
            },
            "paymentFlow": {
                "type": "PG_CHECKOUT",
                "message": self.message,
                "merchantUrls": {
                    "redirectUrl": self.redirect_url,
                },
            },
        })
    }
}

/// A client of one merchant.
pub struct PhonePe {
    api_url: String,
    auth_url: String,
    sandbox: bool,
    timeout: std::time::Duration,
    credentials: Credentials,
}

impl PhonePe {
    pub fn new(settings: &Settings) -> Result<Self, ApiError> {
        let credentials = settings.credentials.clone().ok_or(ApiError::NotConfigured)?;

        Ok(Self {
            api_url: settings.api_url.clone(),
            auth_url: settings.auth_url.clone(),
            sandbox: settings.sandbox,
            timeout: settings.timeout.into(),
            credentials,
        })
    }

    /// `POST /checkout/v2/pay`.
    pub async fn create_order(&self, order: &NewOrder) -> Result<CreatedOrder, ApiError> {
        let body = order.body();
        let answer = self
            .authorized(|token| {
                client::post(format!("{}/checkout/v2/pay", self.api_url))
                    .header("Authorization", format!("O-Bearer {token}"))
                    .accept_json()
                    .json(body.clone())
                    .timeout(self.timeout)
            })
            .await?;

        let order_id =
            text(&answer["orderId"]).ok_or_else(|| ApiError::Uncertain("the answer names no order".into()))?;
        let redirect_url = text(&answer["redirectUrl"])
            .filter(|url| url.starts_with("https://"))
            .ok_or_else(|| ApiError::Uncertain("the answer holds no secure redirect URL".into()))?;

        Ok(CreatedOrder {
            order_id,
            state: text(&answer["state"]).unwrap_or_else(|| "PENDING".into()),
            redirect_url,
            expire_at: integer(&answer["expireAt"]),
        })
    }

    /// `GET /checkout/v2/order/{merchantOrderId}/status`: the status PhonePe holds now.
    pub async fn order_status(&self, merchant_order_id: &str) -> Result<OrderStatus, ApiError> {
        let path = format!(
            "{}/checkout/v2/order/{}/status?details=false",
            self.api_url,
            segment(merchant_order_id)
        );

        let answer = self
            .authorized(|token| {
                client::get(path.clone())
                    .header("Authorization", format!("O-Bearer {token}"))
                    .accept_json()
                    .timeout(self.timeout)
            })
            .await;

        match answer {
            Err(ApiError::Refused { status: 404, .. }) => Err(ApiError::NotFound),
            Err(ApiError::Refused { code, .. }) if code.contains("NOT_FOUND") => Err(ApiError::NotFound),
            Err(error) => Err(error),
            Ok(raw) => OrderStatus::from_value(raw),
        }
    }

    /// Sends the request with the cached token, and once more with a new one when PhonePe says
    /// the token is no longer valid.
    async fn authorized(&self, request: impl Fn(&str) -> client::PendingRequest) -> Result<Value, ApiError> {
        let token = self.token(false).await?;
        let response = request(&token).await;

        if let Ok(response) = &response
            && response.status().as_u16() == 401
        {
            let token = self.token(true).await?;
            return decode(request(&token).await);
        }

        decode(response)
    }

    /// The OAuth token, cached under the client and environment until shortly before it expires.
    async fn token(&self, renew: bool) -> Result<String, ApiError> {
        let key = format!(
            "phonepe:token:{}",
            hex::encode(Sha256::digest(format!(
                "{}|{}|{}|{}",
                self.sandbox, self.auth_url, self.credentials.client_id, self.credentials.client_version
            )))
        );

        if !renew && let Ok(Some(token)) = laravel::cache::get::<String>(&key).await {
            return Ok(token);
        }

        let response = client::post(self.auth_url.clone())
            .form([
                ("client_id", self.credentials.client_id.as_str()),
                ("client_version", self.credentials.client_version.as_str()),
                ("client_secret", self.credentials.client_secret.as_str()),
                ("grant_type", "client_credentials"),
            ])
            .accept_json()
            .timeout(self.timeout)
            .await;

        let answer = decode(response)?;
        let token = text(&answer["access_token"]).ok_or_else(|| ApiError::Uncertain("no access token".into()))?;

        let now = laravel::now().timestamp().as_second();
        let lifetime = integer(&answer["expires_at"]).map_or(3000, |expires_at| expires_at - now - 120);

        if lifetime > 0 {
            let _ = laravel::cache::put(&key, &token, lifetime.seconds()).await;
        }

        Ok(token)
    }
}

/// Whether the webhook's `Authorization` header is `SHA256(username:password)`, compared in
/// constant time.
pub fn webhook_authorized(username: &str, password: &str, header: &str) -> bool {
    let expected = hex::encode(Sha256::digest(format!("{username}:{password}")));
    let given = header.trim();
    let given = given
        .strip_prefix("SHA256 ")
        .or_else(|| given.strip_prefix("SHA256(").and_then(|rest| rest.strip_suffix(')')))
        .unwrap_or(given)
        .to_ascii_lowercase();

    expected.len() == given.len()
        && expected
            .bytes()
            .zip(given.bytes())
            .fold(0u8, |difference, (left, right)| difference | (left ^ right))
            == 0
}

fn decode(response: Result<client::Response, client::Error>) -> Result<Value, ApiError> {
    let response = response.map_err(|error| ApiError::Uncertain(error.to_string()))?;
    let status = response.status().as_u16();

    if response.successful() {
        return response
            .json::<Value>()
            .map_err(|error| ApiError::Uncertain(error.to_string()));
    }

    let code = response
        .json::<Value>()
        .ok()
        .and_then(|body| text(&body["code"]).or_else(|| text(&body["errorCode"])))
        .unwrap_or_default();

    if response.server_error() || matches!(status, 401 | 408 | 409 | 425 | 429) {
        return Err(ApiError::Uncertain(format!("HTTP {status} {code}")));
    }

    Err(ApiError::Refused { status, code })
}

/// A merchant order id kept to the characters PhonePe allows in it.
fn segment(id: &str) -> String {
    id.chars()
        .filter(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
        .collect()
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn integer(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_i64(),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_the_webhook_authorization() {
        let hash = hex::encode(Sha256::digest("merchant:secret"));

        assert!(webhook_authorized("merchant", "secret", &hash));
        assert!(webhook_authorized("merchant", "secret", &hash.to_uppercase()));
        assert!(webhook_authorized("merchant", "secret", &format!("SHA256 {hash}")));
        assert!(!webhook_authorized("merchant", "other", &hash));
        assert!(!webhook_authorized("merchant", "secret", ""));
    }

    #[test]
    fn reads_a_status_and_its_completed_payment() {
        let status = OrderStatus::from_value(json!({
            "orderId": "OMO123",
            "state": "COMPLETED",
            "amount": 12345,
            "metaInfo": { "udf1": "ref" },
            "paymentDetails": [
                { "transactionId": "T1", "state": "FAILED", "amount": 12345 },
                { "transactionId": "T2", "state": "COMPLETED", "amount": 12345, "paymentMode": "UPI_QR" },
            ],
        }))
        .unwrap();

        assert_eq!(status.order_id.as_deref(), Some("OMO123"));
        assert_eq!(status.amount, Some(12345));
        assert_eq!(status.udf1.as_deref(), Some("ref"));
        assert_eq!(
            status
                .completed_payment()
                .and_then(|detail| detail.transaction_id.as_deref()),
            Some("T2")
        );
        assert!(OrderStatus::from_value(json!({})).is_err());
    }

    #[test]
    fn writes_the_documented_pay_body() {
        let body = NewOrder {
            merchant_order_id: "RRPP_7_ABC".into(),
            amount: 12345,
            expire_after: 1200,
            message: "Order 7".into(),
            redirect_url: "https://shop.test/phonepe/callback?merchantOrderId=RRPP_7_ABC".into(),
            reference: "ref".into(),
            order_number: "7".into(),
        }
        .body();

        assert_eq!(body["amount"], 12345);
        assert_eq!(body["paymentFlow"]["type"], "PG_CHECKOUT");
        assert_eq!(
            body["paymentFlow"]["merchantUrls"]["redirectUrl"],
            "https://shop.test/phonepe/callback?merchantOrderId=RRPP_7_ABC"
        );
        assert_eq!(body["metaInfo"]["udf1"], "ref");
    }

    #[test]
    fn keeps_merchant_order_ids_to_their_characters() {
        assert_eq!(segment("RRPP_7-AB"), "RRPP_7-AB");
        assert_eq!(segment("../x?y=1"), "xy1");
    }
}
