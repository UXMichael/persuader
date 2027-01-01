//! The model library: provider profiles and models the user added themselves,
//! the metadata (context window, prices) of known models, and the usage of all.
//!
//! A separate crate because the agent and the desktop app both need it: the
//! app shows and changes the library, the agent sends requests to its profiles.
//! In the same way the agent writes the log of the usage and the app reads it.

pub mod alias;
pub mod config;
#[cfg(feature = "connect")]
pub mod connect;
pub mod info;
pub mod library;
pub mod list;
pub mod price;
pub mod providers;
pub mod target;
pub mod usage;
