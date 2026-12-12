//! The plugin installed in a storefront of the core, on PostgreSQL, paying through a stand-in of
//! PhonePe's API (`mock`) behind the HTTP client's fake: no request leaves the process. Every
//! scenario goes through the storefront's own checkout.

#![recursion_limit = "256"]

mod fixture;
mod mock;
mod support;

mod admin;
mod availability;
mod checkout;
mod history;
mod retries;
mod returns;
mod webhook;
