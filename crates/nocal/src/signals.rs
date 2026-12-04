//! Ctrl-C, SIGTERM and SIGHUP for the commands that must stop cleanly:
//! `nocal agent serve` (the service manager stops it), `nocal agent test`
//! and `nocal ask` (a run is stopped and reported, not left behind).
//! Other commands keep the default: the signal ends the process.

use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

static STOP: AtomicBool = AtomicBool::new(false);
static COUNT: AtomicUsize = AtomicUsize::new(0);
static INSTALL: Once = Once::new();

#[cfg(unix)]
extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
    COUNT.fetch_add(1, Ordering::SeqCst);
}

#[cfg(unix)]
fn install_handlers() {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: the handler only stores to an atomic, which is
        // async-signal-safe. sigaction is given a zeroed, valid struct.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_signal as *const () as libc::sighandler_t;
            libc::sigemptyset(&mut action.sa_mask);
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

#[cfg(windows)]
fn install_handlers() {
    type Handler = unsafe extern "system" fn(u32) -> i32;
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(handler: Option<Handler>, add: i32) -> i32;
    }
    unsafe extern "system" fn on_ctrl(_: u32) -> i32 {
        STOP.store(true, Ordering::SeqCst);
        COUNT.fetch_add(1, Ordering::SeqCst);
        1
    }
    // SAFETY: registers a handler that only stores to an atomic.
    unsafe {
        SetConsoleCtrlHandler(Some(on_ctrl), 1);
    }
}

#[cfg(not(any(unix, windows)))]
fn install_handlers() {}

/// Catch the stop signals from now on, instead of dying on them.
pub fn catch_stop_signals() {
    INSTALL.call_once(install_handlers);
}

/// True once a stop signal came (after `catch_stop_signals`).
pub fn stop_requested() -> bool {
    STOP.load(Ordering::SeqCst)
}

/// How many stop signals came, so a second Ctrl-C can be told apart.
pub fn stop_count() -> usize {
    COUNT.load(Ordering::SeqCst)
}

/// Block until a stop signal comes.
pub fn wait_for_stop() {
    catch_stop_signals();
    while !stop_requested() {
        std::thread::sleep(Duration::from_millis(100));
    }
}
