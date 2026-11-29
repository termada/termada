//! Termada's JSON API: one request per line on the API socket,
//! `{"id", "method", "params"}`, answered by one reply line. The request
//! and reply types, their field names and defaults, and the command line
//! that builds requests from arguments are adapted from Herdr (Copyright Herdr contributors, Apache-2.0; see NOTICE).

pub mod cli;
pub mod client;
pub mod manifest;
pub mod schema;
