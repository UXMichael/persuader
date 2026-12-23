//! The model library: provider profiles and models the user added themselves,
//! and the metadata (context window, prices) of known models.
//!
//! A separate crate because the agent and the desktop app both need it: the
//! app shows and changes the library, the agent sends requests to its profiles.

pub mod alias;
pub mod info;
pub mod library;
pub mod price;
