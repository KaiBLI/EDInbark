use serde::Serialize;

use super::ensemble::Ensemble;
use super::msc::AudioResult;
use super::pad::dl::DlObject;
use super::pad::mot::MotImage;
use super::DabStats;

#[derive(Debug, Serialize)]
pub enum DabEvent {
    //
    EnsembleUpdated(Ensemble),
    /// DAB+ (AAC) or DAB (MP2) frames - see `AudioResult::audio_format`
    AudioFramesExtracted(AudioResult),
    //
    MotImageReceived(MotImage),
    DlObjectReceived(DlObject),
    //
    DabStatsUpdated(DabStats),
}

#[cfg(target_arch = "wasm32")]
mod platform {
    use super::*;
    use futures::channel::mpsc::{unbounded, UnboundedReceiver, UnboundedSender};
    use once_cell::unsync::OnceCell;
    use std::cell::RefCell;
    use std::rc::Rc;

    thread_local! {
        static EVENT_TX: OnceCell<Rc<RefCell<UnboundedSender<DabEvent>>>> = OnceCell::new();
    }

    pub fn init_event_bus() -> UnboundedReceiver<DabEvent> {
        let (tx, rx) = unbounded::<DabEvent>();
        EVENT_TX.with(|cell| {
            cell.set(Rc::new(RefCell::new(tx)))
                .expect("Already initialized");
        });
        rx
    }

    pub fn emit_event(event: DabEvent) {
        EVENT_TX.with(|cell| {
            if let Some(tx) = cell.get() {
                let _ = tx.borrow_mut().unbounded_send(event);
            }
        });
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod platform {
    use super::*;
    use once_cell::sync::OnceCell;
    use std::sync::Mutex;
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

    static EVENT_TX: OnceCell<Mutex<UnboundedSender<DabEvent>>> = OnceCell::new();

    tokio::task_local! {
        static SCOPED_TX: UnboundedSender<DabEvent>;
    }

    pub fn init_event_bus() -> UnboundedReceiver<DabEvent> {
        let (tx, rx) = unbounded_channel::<DabEvent>();
        EVENT_TX
            .set(Mutex::new(tx))
            .expect("Event bus already initialized");
        rx
    }

    /// Runs `fut` with its own event sink: events emitted while it runs go to `tx`
    /// instead of the global bus. Lets one process run several `DabSource`s
    /// (e.g. a server), each with its own events, e.g.
    /// `scoped_events(tx.clone(), source.feed(&data)).await`.
    pub async fn scoped_events<F: std::future::Future>(
        tx: UnboundedSender<DabEvent>,
        fut: F,
    ) -> F::Output {
        SCOPED_TX.scope(tx, fut).await
    }

    pub fn emit_event(event: DabEvent) {
        let mut event = Some(event);
        let _ = SCOPED_TX.try_with(|tx| {
            if let Some(event) = event.take() {
                let _ = tx.send(event);
            }
        });

        // not in a scope: global bus (if initialized)
        if let Some(event) = event {
            if let Some(tx) = EVENT_TX.get() {
                let _ = tx.lock().unwrap().send(event);
            }
        }
    }
}

// re-export unified interface from the platform module
pub use platform::{emit_event, init_event_bus};
#[cfg(not(target_arch = "wasm32"))]
pub use platform::scoped_events;
