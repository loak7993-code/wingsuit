//! Platform-independent core of wingsuit: the action model, the policy engine,
//! the safety guard, the audit trail, model providers and the agent loop.
//!
//! Nothing in this crate touches a desktop. Platform backends implement
//! [platform::Platform]; tests and demos use [platform::FakePlatform].

#![forbid(unsafe_code)]

pub mod action;
pub mod agent;
pub mod audit;
pub mod budget;
pub mod config;
pub mod frame;
pub mod ground;
pub mod guard;
pub mod ipc;
pub mod keys;
pub mod platform;
pub mod policy;
pub mod privacy;
pub mod prompt;
pub mod provenance;
pub mod provider;
pub mod ring;
pub mod router;
pub mod ui;
