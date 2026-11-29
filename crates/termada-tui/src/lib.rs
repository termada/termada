//! Termada's terminal client. It draws screen frames from the daemon and
//! sends keys back; it never parses PTY output.

pub mod action;
mod app;
pub mod bell;
pub mod binary;
pub mod briefing;
pub mod card;
mod conn;
pub mod control;
pub mod copy;
mod desktop;
pub mod draw;
pub mod file_tree;
mod input;
pub mod jumps;
pub mod keymap;
pub mod last;
mod last_screens;
pub mod layout;
pub use termada_proto::links;
mod machines;
pub mod menu;
pub mod navigator;
pub mod new_chat;
pub mod notify;
pub mod palette;
pub mod panel;
pub mod picker;
pub mod plugin_actions;
pub mod plugins_page;
pub mod projects;
pub mod select;
pub mod settings;
mod sound;
pub mod term_caps;
pub mod theme;
pub mod view;
pub mod views;

pub use app::{ClientError, Ended, run};
pub use conn::{
    Conn, ConnError, Endpoint, LinkMachine, LinkSsh, Reader, Remote, Target, Via, connect,
    connect_socket,
};
