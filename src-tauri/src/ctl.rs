//! Progress reporting, cancellation and a test hook shared by long operations.

use crate::paths::Res;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Serialize, Clone, Debug)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    pub file: String,
}

pub struct Ctl<'a> {
    pub cancel: &'a AtomicBool,
    pub progress: &'a dyn Fn(Progress),
    /// Test hook: simulate the process dying after this many files, with no undo.
    pub crash_after: Option<usize>,
}

impl Ctl<'_> {
    pub fn check_cancel(&self) -> Res<()> {
        if self.cancel.load(Ordering::SeqCst) {
            Err("Cancelled. Nothing further was changed; anything already done was undone or can be finished by running the operation again.".into())
        } else {
            Ok(())
        }
    }

    pub fn report(&self, done: usize, total: usize, file: &str) {
        (self.progress)(Progress { done, total, file: file.to_string() });
    }
}
