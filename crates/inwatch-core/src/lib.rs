//! InWatch's shared core: encrypted storage, mail sync and provider connections.
//!
//! The interface reads only from [`store::Store`]. [`sync::Engine`] keeps it matching the
//! server. A new mail service is added by implementing [`provider::MailProvider`].
//! IDs such as SYNC-1 refer to `docs/reliability.md`.
pub mod auth;
pub mod availability;
pub mod calendar;
pub mod changes;
pub mod check;
pub mod compose;
pub mod discover;
pub mod files;
pub mod google;
pub mod graph;
pub mod imap;
pub mod keep;
pub mod leaving;
mod limit;
mod line;
pub mod links;
pub mod microsoft;
pub mod outbox;
pub mod provider;
pub mod rule_trial;
pub mod rule_work;
pub mod rules;
pub mod search;
mod smtp;
pub mod snooze;
pub mod speech;
pub mod store;
pub mod sync;
pub mod text;
pub mod view;
