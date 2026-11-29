//! What every part of Termada leans on: files written whole or not at all,
//! the local socket between its processes, and the signatures on what it
//! publishes.

pub mod fs;
pub mod local;
pub mod process;
pub mod sign;
