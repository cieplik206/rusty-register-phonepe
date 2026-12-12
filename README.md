# rusty-register-phonepe

PhonePe payments (Standard Checkout v2, INR) for [Rusty Register](https://github.com/cieplik206/rusty-register) shops on Laravel for Rust and PostgreSQL.

The plugin replaces the core's built-in PhonePe method. It keeps the method code `phonepe`, the admin configuration fields (`sales.payment_methods.phonepe.*`), the `/phonepe/*` URLs and the translations, and it brings its own migrations, routes, view, image and tests. It is **off by default**.

Checkout lists PhonePe only when all of these hold:

- `PHONEPE_ENABLED=true`;
- the admin panel's *Status* switch for PhonePe is not off (a store that never saved it is not held back by it);
- a client id, client secret and merchant id are set, in the environment or in the admin panel. The placeholder credentials the core's `payment_methods` configuration ships are never used;
- the cart's base and display currencies are both INR, and it totals at least ₹1.00.

## Installing

1. Add the crate next to the core:

   ```toml
   [dependencies]
   rusty-register = { version = "0.1.0", git = "https://github.com/cieplik206/rusty-register.git", branch = "main" }
   rusty-register-phonepe = { git = "https://github.com/cieplik206/rusty-register-phonepe.git", branch = "main" }
   ```

   Then run `cargo check` to update the lockfile.

   The plugin serves the same `/phonepe/*` paths the core's built-in method did, so that PhonePe's dashboard settings and open payment links keep working. It therefore needs a core that no longer registers its own PhonePe routes: with a core that still does, the application refuses to start with a "registered twice" route error.

2. Register the provider after the core's in `src/app.rs`:

   ```rust
   .with_providers(|providers| {
       providers.add(rusty_register::RustyRegisterServiceProvider);
       providers.add(rusty_register_phonepe::PhonePeServiceProvider);
   })
   ```

3. Migrate. This creates `phonepe_payments`, `phonepe_attempts` and `phonepe_events`; no core table is changed:

   ```bash
   cargo run --locked -- migrate
   ```

4. Configure the plugin from [`examples/phonepe.env.example`](examples/phonepe.env.example). Every value in that file is fictitious. Keep real credentials in the shop's environment or in the admin panel, never in Git. A minimal production setup:

   ```dotenv
   PHONEPE_ENABLED=true
   PHONEPE_SANDBOX=false
   PHONEPE_CLIENT_ID=<from the PhonePe dashboard>
   PHONEPE_CLIENT_SECRET=<from the PhonePe dashboard>
   PHONEPE_CLIENT_VERSION=1
   PHONEPE_MERCHANT_ID=<your merchant id>
   PHONEPE_WEBHOOK_USERNAME=<as set for the webhook>
   PHONEPE_WEBHOOK_PASSWORD=<as set for the webhook>
   ```

5. In PhonePe's dashboard, set the webhook URL to `https://<shop>/phonepe/webhook` with a username and password, and put the same two values in `PHONEPE_WEBHOOK_USERNAME` and `PHONEPE_WEBHOOK_PASSWORD`. Subscribe to the checkout order events.

`APP_URL` must be the shop's public `https://` address: PhonePe sends the shopper back to `{APP_URL}/phonepe/callback`, and the plugin opens no PhonePe order with a non-HTTPS return URL.

`tools/install-check.sh` repeats this whole sequence in an empty directory, outside this repository. It uses a minimal host (`host/`: the core and this plugin only), publishes the core's views, migrates an empty database, and runs the host's tests:

```bash
DATABASE_URL=postgres://postgres:postgres@127.0.0.1:5432/phonepe_host \
TEST_DATABASE_URL=postgres://postgres:postgres@127.0.0.1:5432/phonepe_host_testing \
PLUGIN_GIT=https://github.com/cieplik206/rusty-register-phonepe.git PLUGIN_REV=$(git rev-parse HEAD) \
tools/install-check.sh
```

`CORE_PATH=/path/to/core` builds the host against a local core checkout (a Cargo path override written into the host's own `.cargo/config.toml`), for a core without its built-in PhonePe routes that is not on `main` yet.

The host's tests check two things: that checkout leaves PhonePe out until it is enabled, and that a simple product can be bought through the storefront and a (local) PhonePe stand-in.

## Settings

| Variable | Default | Meaning |
|---|---|---|
| `PHONEPE_ENABLED` | `false` | Offer PhonePe at checkout. |
| `PHONEPE_SANDBOX` | admin field, else `true` | `true`: UAT sandbox (`api-preprod.phonepe.com/apis/pg-sandbox`); `false`: production (`api.phonepe.com/apis/pg`, OAuth at `api.phonepe.com/apis/identity-manager`). |
| `PHONEPE_CLIENT_ID`, `PHONEPE_CLIENT_SECRET` | admin fields | The merchant's OAuth client. |
| `PHONEPE_CLIENT_VERSION` | admin field, else `1` | The client version PhonePe issues with the client id. |
| `PHONEPE_MERCHANT_ID` | admin field | The merchant id webhooks must name. |
| `PHONEPE_WEBHOOK_USERNAME`, `PHONEPE_WEBHOOK_PASSWORD` | unset | When both are set, a webhook must carry `Authorization: SHA256(username:password)`. |
| `PHONEPE_TIMEOUT` | `15` | Seconds one request to PhonePe may take. |
| `PHONEPE_EXPIRE_AFTER` | `1200` | Seconds the shopper has to pay on PhonePe's page (clamped to 300..3600). |
| `PHONEPE_API_URL`, `PHONEPE_AUTH_URL` | unset | Only for a local test double. |

A value set in the environment wins over the admin panel. The admin panel's fields are read per channel and locale, as the core stores them, so shops that configured PhonePe in the admin panel keep working without new variables. The title, description, logo and sort order shown at checkout come from the admin panel, else from the plugin's translations and image.

The OAuth access token is cached in the application's cache until shortly before it expires. It is never stored in the database or an order.

## Routes

| Route | What it does |
|---|---|
| `GET /phonepe/pay/{reference}` | The payment page checkout sends the shopper to. It opens (or reopens) the PhonePe order and redirects to PhonePe's page, or shows where the payment stands. |
| `POST /phonepe/pay/{reference}` | Opens the next attempt after a failed one. The form carries the attempt number it offers. |
| `GET\|POST /phonepe/callback?merchantOrderId=…` | The shopper's return from PhonePe. It reads the status from PhonePe's API; the return itself confirms nothing. No CSRF (PhonePe may post). |
| `GET /phonepe/cancel?merchantOrderId=…` | The same check for a shopper who backed out. |
| `GET /phonepe/redirect` | The core's old redirect route: back to the payment this browser opened, else to the cart. |
| `POST /phonepe/webhook` | PhonePe's webhook. No CSRF. |

The `reference` is a random UUID (32 hex digits), so payment links cannot be guessed.

## How a payment is kept

- **The order is the core's.** Checkout places it once. Inside the core's order transaction, `checkout_redirect` only stores the plugin's payment row (amount in paise, `INR`, the channel and the merchant id at that time), moves the order to `pending_payment` and returns the local payment page URL. Nothing is sent to PhonePe inside a database transaction.
- **One payment per order** (`phonepe_payments.order_id` is unique). Its state is `awaiting`, `paid` or `reconcile`. The amount is converted exactly from the order's decimal total (`bigint` paise, at least 100), and the order's grand total, base currency and order currency must match it.
- **Attempts.** Each PhonePe order is an attempt with its own `merchantOrderId` (`RRPP{order}N{number}{random}`, at most 63 characters). An attempt is `sending` while the request is out, then `pending`, `completed` or `failed`, or `uncertain` when PhonePe's answer was lost. The database allows one open attempt per payment, binds each PhonePe transaction id to one attempt, and lets a payment be marked paid by one attempt only.
- **A lost answer** is never followed by a second PhonePe order. The attempt stays `uncertain`, and the next visit asks PhonePe for its status first. Only when PhonePe says it never received the order (`404`) may the shopper try again, as a new attempt.
- **A double click** or a stale form opens nothing new: a new attempt needs the number the page offered, and only after the previous attempt failed.
- **Every confirmation comes from PhonePe's status API** (`GET /checkout/v2/order/{merchantOrderId}/status`), with the merchant's credentials. Webhook bodies and browser returns only say which order to ask about. Before anything is booked, the status must name the attempt's PhonePe `orderId`, carry the payment's reference in `metaInfo.udf1`, be `COMPLETED` in `INR` for exactly the payment's amount in paise, and hold a completed payment detail with a transaction id and the same amount.
- **Settling** happens once, under row locks on the payment and the order, then:
  - invoice the order (the core's invoice, or the latest one);
  - record one `order_transactions` row (`transaction_id` = PhonePe's transaction id, `type` and `payment_method` = `phonepe`, `amount` = the confirmed amount);
  - move the order to `processing`;
  - keep `phonePe_merchant_order_id`, `phonePe_order_id`, `phonePe_transaction_id` and `phonePe_status` in the order payment's `additional` data;
  - add an order comment.
  Unique constraints on the transaction id and the paid attempt back the locks, so repeated or concurrent confirmations settle nothing twice.
- **Unusual confirmations** are commented on and left for a refund in PhonePe's dashboard: a second confirmed attempt of a paid order, and a confirmed payment of a canceled order (which moves the payment to `reconcile` instead of reviving the order).
- **Webhooks:**
  - with the webhook username and password configured, a wrong `Authorization` gets 401;
  - a `merchantId` other than the payment's and the configured one gets 403;
  - an unknown `merchantOrderId` gets 200 and is recorded as `unknown_order`; refund events are recorded and ignored;
  - otherwise the plugin reads the order's status and answers 200 with the outcome, or 503 when PhonePe could not be asked, so that PhonePe delivers again.
- **Events.** Every webhook, return and payment page check is recorded in `phonepe_events` (source, `merchantOrderId`, event, state, outcome) for support. Credentials, tokens and webhook headers are never stored or logged; `Credentials`' `Debug` redacts the secret.

## Compatibility with the core's built-in method

- The method code (`phonepe`), the admin configuration keys and the URL paths are unchanged, so existing carts and orders keep their method, and the webhook URL in PhonePe's dashboard needs no change.
- The plugin keeps its own state in its own tables and changes no core table. Orders placed before the switch keep their `phonepe` method, title and transactions. A payment that was in flight under the core's built-in method at the moment of the switch is not settled by the plugin: its webhook is answered 200, recorded as `unknown_order` and logged, so such orders should be checked in PhonePe's dashboard.
- The core stored the access token in the order payment's `additional` data; the plugin does not.
- The production OAuth URL is PhonePe's documented `identity-manager` endpoint, not the core's `/apis/pg/v1/oauth/token`.

## Tests

```bash
TEST_DATABASE_URL=postgres://postgres:postgres@127.0.0.1:5432/phonepe_testing cargo test --locked
```

Every test runs through the real providers on PostgreSQL, each in its own never-committed transaction. PhonePe is played by a stand-in in `tests/phonepe/mock.rs` behind the HTTP client's fake, with stray requests refused, so no request leaves the machine. The stand-in checks the OAuth form and the `O-Bearer` token, keeps the orders it opened, and lets a test pay or fail an order, tamper with a status, lose an answer, drop a request, refuse a request or be unreachable.

| Module | Covers |
|---|---|
| `admin` | Migrations, the registered gateway and the admin configuration section. |
| `availability` | Installed but disabled, missing credentials, switched off in the admin panel, another currency, the listing and selection, admin-panel credentials, title, sort and logo. |
| `checkout` | A cart and a buy now order paid with PhonePe; the same order always gets the same payment. |
| `webhook` | Duplicate and repeated confirmations, a webhook claiming success PhonePe does not confirm, another merchant, authorization, tampered amount/currency/order/reference, PhonePe unreachable, a failed payment, unknown and malformed webhooks, a canceled order. |
| `returns` | Coming back without paying, a failed payment, an unknown order, the old redirect route. |
| `retries` | New attempts, a lost answer, a request PhonePe never received, a refused request, a second confirmed payment, and the database constraints. |

Lines starting with `EVIDENCE` (shown with `-- --nocapture`) print, for each money scenario, the order number, amount in paise, attempts, transaction ids, invoices and final order status.

Concurrency is checked through the row locks and unique constraints the tests exercise one request after another: tests share one database connection, so truly parallel requests cannot be run inside a test transaction.

### CI

CI runs `cargo fmt`, Clippy, the tests above against a PostgreSQL service, and `cargo package --list`. A second job runs `tools/install-check.sh` with the plugin pinned to the commit under test. No secrets are needed.

## License

MIT. See `LICENSE`, and `NOTICE.md` for the parts derived from Bagisto (`LICENSE-BAGISTO.md`).
