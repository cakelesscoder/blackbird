//! What every part of the interface shares: the backend, its events and the cover loader.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use parking_lot::{Mutex, RwLock};
use serde_json::Value;

use blackbird_core::player::Core;

pub struct Ctx {
    pub core: Arc<Core>,
    pub peq: Arc<blackbird_core::peq::Peq>,
    pub hub: Hub,
    pub covers: crate::covers::Covers,
}

type Handler = Rc<dyn Fn(&Value)>;

thread_local! {
    /// Handlers live on the UI thread (they hold Slint handles).
    static HANDLERS: RefCell<HashMap<String, Vec<Handler>>> = RefCell::new(HashMap::new());
}

/// Backend events, delivered on the UI thread. Events that arrive faster than the UI takes them
/// are merged: a handler sees the newest payload of each name (except "toast", where each counts).
#[derive(Clone)]
pub struct Hub {
    wanted: Arc<RwLock<HashSet<String>>>,
    pending: Arc<Mutex<(HashMap<String, Value>, Vec<Value>, bool)>>,
}

impl Hub {
    pub fn new() -> Self {
        Self { wanted: Default::default(), pending: Arc::new(Mutex::new((HashMap::new(), Vec::new(), false))) }
    }

    /// Run `f` (on the UI thread) for every `event` the backend sends.
    pub fn on(&self, event: &str, f: impl Fn(&Value) + 'static) {
        self.wanted.write().insert(event.to_string());
        HANDLERS.with(|h| h.borrow_mut().entry(event.to_string()).or_default().push(Rc::new(f)));
    }

    pub fn filter(&self) -> impl Fn(&str) -> bool + Send + Sync + 'static {
        let w = self.wanted.clone();
        move |e| w.read().contains(e)
    }

    pub fn sink(&self) -> impl Fn(&str, Value) + Send + Sync + 'static {
        let pending = self.pending.clone();
        move |event, v| {
            let schedule = {
                let mut p = pending.lock();
                if event == "toast" {
                    p.1.push(v);
                } else {
                    p.0.insert(event.to_string(), v);
                }
                !std::mem::replace(&mut p.2, true)
            };
            if schedule {
                let pending = pending.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    let (events, toasts) = {
                        let mut p = pending.lock();
                        p.2 = false;
                        (std::mem::take(&mut p.0), std::mem::take(&mut p.1))
                    };
                    HANDLERS.with(|h| {
                        let h = h.borrow();
                        for (name, v) in events.iter() {
                            for f in h.get(name).into_iter().flatten() {
                                f(v);
                            }
                        }
                        for v in &toasts {
                            for f in h.get("toast").into_iter().flatten() {
                                f(v);
                            }
                        }
                    });
                });
            }
        }
    }
}
