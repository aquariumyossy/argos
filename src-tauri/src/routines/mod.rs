//! 行動予定: scheduled background routines, pending results, and the taskbar badge.

pub mod badge;
pub mod commands;
pub mod deliver;
pub mod manage;
pub mod pending;
pub mod queue;
pub mod runner;
pub mod runtime;
pub mod safety;
pub mod schedule;

pub use runtime::{spawn_scheduler, Runtime};
