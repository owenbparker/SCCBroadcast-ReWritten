//! A change counter threads can wait on: the Python parts' `self.version += 1;
//! self._cond.notify_all()` and `app.wait(1.0)`.

use parking_lot::{Condvar, Mutex};
use std::time::Duration;

#[derive(Default)]
pub struct Signal {
    v: Mutex<u64>,
    cv: Condvar,
}

impl Signal {
    pub fn new() -> Signal {
        Signal::default()
    }
    /// Something changed: the count goes up and every waiter wakes.
    pub fn bump(&self) -> u64 {
        let mut v = self.v.lock();
        *v += 1;
        self.cv.notify_all();
        *v
    }
    pub fn version(&self) -> u64 {
        *self.v.lock()
    }
    /// Waits up to `timeout` for the count to move past `seen`; returns the
    /// count now.
    pub fn wait_past(&self, seen: u64, timeout: Duration) -> u64 {
        let mut v = self.v.lock();
        if *v == seen {
            let _ = self.cv.wait_for(&mut v, timeout);
        }
        *v
    }
    /// Waits up to `timeout` for any change (`app.wait(t)`).
    pub fn wait(&self, timeout: Duration) -> u64 {
        let mut v = self.v.lock();
        let _ = self.cv.wait_for(&mut v, timeout);
        *v
    }
}
