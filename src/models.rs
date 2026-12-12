//! The plugin's records: the PhonePe payment of an order, each PhonePe order opened to pay it,
//! and what the plugin made of every webhook, return and status check.
//!
//! Three states stay apart: the order's status belongs to the core (`pending_payment`, then
//! `processing`), the payment's state says whether the order is paid, and each attempt keeps the
//! state PhonePe last confirmed for its own merchant order id.

use laravel::model::model;
use laravel::time::Timestamp;

/// The payment of one order through PhonePe, in paise.
#[model(table = "phonepe_payments")]
pub struct PhonePePayment {
    pub id: i64,
    pub order_id: i32,
    /// The token of the shopper's payment link.
    pub reference: String,
    pub channel_code: Option<String>,
    /// The merchant the order is paid to, as configured when checkout placed it.
    pub merchant_id: String,
    pub amount: i64,
    pub currency: String,
    #[default]
    pub state: String,
    pub paid_attempt_id: Option<i64>,
    pub order_transaction_id: Option<i32>,
    pub invoice_id: Option<i32>,
    pub paid_at: Option<Timestamp>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

impl PhonePePayment {
    /// Waiting for the money.
    pub const AWAITING: &str = "awaiting";
    /// Paid, confirmed by PhonePe and settled on the order.
    pub const PAID: &str = "paid";
    /// Paid and confirmed for an order canceled first: money to reconcile by hand.
    pub const RECONCILE: &str = "reconcile";

    pub fn is_awaiting(&self) -> bool {
        self.state == Self::AWAITING
    }

    pub fn order_key(&self) -> u32 {
        u32::try_from(self.order_id).unwrap_or_default()
    }
}

/// One PhonePe order opened for the payment, under its own merchant order id.
#[model(table = "phonepe_attempts")]
pub struct PhonePeAttempt {
    pub id: i64,
    pub payment_id: i64,
    pub number: i32,
    pub merchant_order_id: String,
    /// PhonePe's `orderId`, which binds every later status to this attempt.
    pub phonepe_order_id: Option<String>,
    pub status: String,
    pub redirect_url: Option<String>,
    pub expire_at: Option<Timestamp>,
    pub transaction_id: Option<String>,
    pub payment_mode: Option<String>,
    pub created_at: Option<Timestamp>,
    pub updated_at: Option<Timestamp>,
}

/// The state of an attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttemptStatus {
    /// The request to open the order is out.
    Sending,
    /// The request went out and no usable answer came back: only the order status can tell
    /// whether PhonePe opened it.
    Uncertain,
    /// PhonePe opened the order and waits for the shopper.
    Pending,
    /// PhonePe confirmed the payment.
    Completed,
    /// PhonePe refused to open the order, or the order ended unpaid.
    Failed,
}

impl AttemptStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sending => "sending",
            Self::Uncertain => "uncertain",
            Self::Pending => "pending",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    pub fn parse(status: &str) -> Self {
        match status {
            "sending" => Self::Sending,
            "pending" => Self::Pending,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            _ => Self::Uncertain,
        }
    }

    pub fn is_open(self) -> bool {
        matches!(self, Self::Sending | Self::Uncertain | Self::Pending)
    }
}

impl PhonePeAttempt {
    pub fn state(&self) -> AttemptStatus {
        AttemptStatus::parse(&self.status)
    }
}

/// A webhook, a return or a status check, and what the plugin did with it.
#[model(table = "phonepe_events")]
pub struct PhonePeEvent {
    pub id: i64,
    pub payment_id: Option<i64>,
    pub attempt_id: Option<i64>,
    pub source: String,
    pub merchant_order_id: Option<String>,
    pub event: Option<String>,
    pub state: Option<String>,
    pub outcome: String,
    pub created_at: Option<Timestamp>,
}
