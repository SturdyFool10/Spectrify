//! Logging setup shared by every Spectrify binary.

use std::sync::Once;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::{fmt, prelude::*, EnvFilter};

/// Installs the global `tracing` subscriber: `fmt` output filtered by `RUST_LOG`, defaulting to `info`. The engine's own log is forwarded into
/// it (see [`forward_engine`]), so one filter and one output show everything.
///
/// Safe to call more than once; later calls are no-ops.
pub fn init() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    if tracing_subscriber::registry().with(filter).with(fmt::layer()).try_init().is_ok() {
        tracing::debug!("logging initialised");
    }
    forward_engine();
}

/// Sends everything the engine logs into `tracing`, once per process:
/// * messages arrive with target `sturdy` and the C++ file, line, function and thread they were logged from, at the matching level
///   (`RUST_LOG=sturdy=debug` for the engine's debug output, `sturdy=off` to silence it);
/// * the engine's own console output is turned off so nothing prints twice;
/// * the engine's minimum severity follows the most verbose level `tracing` is filtering for;
/// * a Rust panic or a fatal signal reports the engine's side of the stack (scopes, native frames) as an error.
pub fn forward_engine() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        use sturdy::diagnostics::LogLevel;
        sturdy::diagnostics::add_log_record_sink(|level, at, message| {
            // a sink must not panic: it is called from inside the engine
            let (file, line, function, thread) = (at.file, at.line, at.function, at.thread_id);
            macro_rules! emit {
                ($lvl:expr) => {
                    tracing::event!(target: "sturdy", $lvl, file, line, function, thread, "{message}")
                };
            }
            match level {
                LogLevel::Trace => emit!(tracing::Level::TRACE),
                LogLevel::Debug => emit!(tracing::Level::DEBUG),
                LogLevel::Info => emit!(tracing::Level::INFO),
                LogLevel::Warn => emit!(tracing::Level::WARN),
                _ => emit!(tracing::Level::ERROR),
            }
        });
        // the sink is the way to see engine output now
        sturdy::diagnostics::set_console_logging(false);
        sturdy::diagnostics::set_log_level(match LevelFilter::current() {
            LevelFilter::TRACE => LogLevel::Trace,
            LevelFilter::DEBUG => LogLevel::Debug,
            LevelFilter::INFO => LogLevel::Info,
            LevelFilter::WARN => LogLevel::Warn,
            _ => LogLevel::Error,
        });
        sturdy::trace::install_panic_hook();
        sturdy::trace::install_crash_handler(None);
    });
}

/// Logs a failed engine call with the engine's own trace of where it went wrong. Read the trace on the thread that made the call, straight after
/// the failure.
pub fn engine_error(what: &str, error: &dyn std::fmt::Display) {
    tracing::error!(target: "sturdy", "{what}: {}", sturdy::trace::describe(error));
}
