//! What the backend needs from the app around it: somewhere to send events, an async runtime,
//! and a way to quit. The frontend makes one `AppHandle` at start-up and hands it to `Core`.

use std::future::Future;
use std::sync::{Arc, OnceLock};

use serde::Serialize;

type Sink = dyn Fn(&str, serde_json::Value) + Send + Sync;

/// Cheap to clone; every clone sends to the same frontend.
#[derive(Clone)]
pub struct AppHandle {
    sink: Arc<Sink>,
    /// Events the frontend listens for; others aren't even serialised.
    wants: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    exit: Arc<dyn Fn(i32) + Send + Sync>,
}

impl AppHandle {
    pub fn new(sink: impl Fn(&str, serde_json::Value) + Send + Sync + 'static, exit: impl Fn(i32) + Send + Sync + 'static) -> Self {
        Self { sink: Arc::new(sink), wants: Arc::new(|_| true), exit: Arc::new(exit) }
    }

    /// Events go nowhere (tests, tools).
    pub fn detached() -> Self {
        Self::new(|_, _| {}, |code| std::process::exit(code))
    }

    /// Only events this says yes to are built and sent.
    pub fn with_filter(mut self, wants: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        self.wants = Arc::new(wants);
        self
    }

    pub fn exit(&self, code: i32) {
        (self.exit)(code)
    }
}

/// Send an event to the frontend (named like the old webview events: "player", "engine", …).
pub trait Emitter {
    fn emit<S: Serialize>(&self, event: &str, payload: S) -> Result<(), String>;
}

impl Emitter for AppHandle {
    fn emit<S: Serialize>(&self, event: &str, payload: S) -> Result<(), String> {
        if !(self.wants)(event) {
            return Ok(());
        }
        let v = serde_json::to_value(payload).map_err(|e| e.to_string())?;
        (self.sink)(event, v);
        Ok(())
    }
}

/// The async runtime the backend's network work runs on.
pub mod async_runtime {
    use super::*;

    fn rt() -> &'static tokio::runtime::Runtime {
        static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
        RT.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("blackbird-rt")
                .enable_all()
                .build()
                .expect("tokio runtime")
        })
    }

    pub fn spawn<F>(f: F) -> tokio::task::JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        rt().spawn(f)
    }

    pub fn spawn_blocking<F, R>(f: F) -> tokio::task::JoinHandle<R>
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        rt().spawn_blocking(f)
    }

    pub fn block_on<F: Future>(f: F) -> F::Output {
        rt().block_on(f)
    }

    pub fn handle() -> tokio::runtime::Handle {
        rt().handle().clone()
    }
}
