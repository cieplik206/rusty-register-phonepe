// The plugin's tables. Uniqueness and the allowed states live in the database, so concurrent
// requests, retried webhooks and restarted workers cannot open, pay or settle an order twice.
use laravel::db::{self, Transaction};

pub async fn migrate(_tx: &mut Transaction<'_>) -> laravel::Result<()> {
    db::query!(
        "CREATE TABLE phonepe_payments (
            id BIGSERIAL PRIMARY KEY,
            order_id INTEGER NOT NULL UNIQUE REFERENCES orders (id) ON DELETE CASCADE,
            reference VARCHAR(64) NOT NULL UNIQUE,
            channel_code VARCHAR(191),
            merchant_id VARCHAR(191) NOT NULL,
            amount BIGINT NOT NULL CHECK (amount >= 100),
            currency CHAR(3) NOT NULL DEFAULT 'INR' CHECK (currency = 'INR'),
            state VARCHAR(16) NOT NULL DEFAULT 'awaiting'
                CHECK (state IN ('awaiting', 'paid', 'reconcile')),
            paid_attempt_id BIGINT UNIQUE,
            order_transaction_id INTEGER UNIQUE REFERENCES order_transactions (id) ON DELETE SET NULL,
            invoice_id INTEGER REFERENCES invoices (id) ON DELETE SET NULL,
            paid_at TIMESTAMP(0) WITHOUT TIME ZONE,
            created_at TIMESTAMP(0) WITHOUT TIME ZONE,
            updated_at TIMESTAMP(0) WITHOUT TIME ZONE,
            CHECK ((state = 'awaiting') = (paid_attempt_id IS NULL))
        );

        CREATE TABLE phonepe_attempts (
            id BIGSERIAL PRIMARY KEY,
            payment_id BIGINT NOT NULL REFERENCES phonepe_payments (id) ON DELETE CASCADE,
            number INTEGER NOT NULL CHECK (number >= 1),
            merchant_order_id VARCHAR(63) NOT NULL UNIQUE,
            phonepe_order_id VARCHAR(100) UNIQUE,
            status VARCHAR(16) NOT NULL
                CHECK (status IN ('sending', 'uncertain', 'pending', 'completed', 'failed')),
            redirect_url TEXT,
            expire_at TIMESTAMP(0) WITHOUT TIME ZONE,
            transaction_id VARCHAR(100) UNIQUE,
            payment_mode VARCHAR(50),
            created_at TIMESTAMP(0) WITHOUT TIME ZONE,
            updated_at TIMESTAMP(0) WITHOUT TIME ZONE,
            UNIQUE (payment_id, number),
            CHECK ((status = 'completed') = (transaction_id IS NOT NULL))
        );
        CREATE UNIQUE INDEX phonepe_attempts_one_open_index ON phonepe_attempts (payment_id)
            WHERE status IN ('sending', 'uncertain', 'pending');

        ALTER TABLE phonepe_payments ADD CONSTRAINT phonepe_payments_paid_attempt_id_foreign
            FOREIGN KEY (paid_attempt_id) REFERENCES phonepe_attempts (id) ON DELETE RESTRICT;

        CREATE TABLE phonepe_events (
            id BIGSERIAL PRIMARY KEY,
            payment_id BIGINT REFERENCES phonepe_payments (id) ON DELETE SET NULL,
            attempt_id BIGINT REFERENCES phonepe_attempts (id) ON DELETE SET NULL,
            source VARCHAR(16) NOT NULL CHECK (source IN ('webhook', 'callback', 'payment')),
            merchant_order_id VARCHAR(100),
            event VARCHAR(64),
            state VARCHAR(32),
            outcome VARCHAR(32) NOT NULL,
            created_at TIMESTAMP(0) WITHOUT TIME ZONE
        );
        CREATE INDEX phonepe_events_merchant_order_id_index ON phonepe_events (merchant_order_id);
        CREATE INDEX phonepe_events_payment_id_index ON phonepe_events (payment_id);"
    )
    .unprepared()
    .await?;

    Ok(())
}
