//! Bounded host-event ingress. The VMM only performs nonblocking queue reads.

use crate::{PresentationClient, VmmEvent};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, TryRecvError, sync_channel},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const EVENT_CAPACITY: usize = 256;
const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(2);

pub struct VmmEventPump {
    receiver: Option<Receiver<Result<VmmEvent, String>>>,
    stopped: Arc<AtomicBool>,
    worker: JoinHandle<()>,
}

impl VmmEventPump {
    /// One worker owns host polling for the session, including slot releases.
    /// Transport errors enter the same ordered queue and fail the session.
    ///
    /// # Errors
    /// Returns an error if the worker cannot start.
    pub fn start(client: PresentationClient, session_id: String) -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        if client.relay_raw().is_some() {
            // Reuse the request's session string on every empty-queue poll.
            let request = crate::RelayRequest::PollVmmEvent { session_id };
            return Self::spawn(move || {
                let (response, surface) = client.relay_request(&request)?;
                if !surface.is_null() {
                    unsafe { crate::limen_xpc_release_surface(surface) };
                    return Err("host-event poll unexpectedly returned a surface".into());
                }
                match response {
                    crate::RelayResponse::VmmEvent(event) => Ok(event),
                    other => Err(format!("unexpected host-event response: {other:?}")),
                }
            });
        }
        Self::spawn(move || client.poll_vmm_event(&session_id))
    }

    fn spawn(
        mut poll: impl FnMut() -> Result<Option<VmmEvent>, String> + Send + 'static,
    ) -> Result<Self, String> {
        let (sender, receiver) = sync_channel(EVENT_CAPACITY);
        let stopped = Arc::new(AtomicBool::new(false));
        let worker_stop = stopped.clone();
        let worker = thread::Builder::new()
            .name("limen-host-events".into())
            .spawn(move || {
                while !worker_stop.load(Ordering::Acquire) {
                    match poll() {
                        Ok(Some(event)) => {
                            // Backpressure blocks only this worker. Never drop keys,
                            // CloseRequested or SlotReleased when the queue fills.
                            if sender.send(Ok(event)).is_err() {
                                break;
                            }
                        }
                        Ok(None) => thread::park_timeout(IDLE_POLL_INTERVAL),
                        Err(error) => {
                            let _ = sender.send(Err(error));
                            break;
                        }
                    }
                }
            })
            .map_err(|error| format!("could not start host-event worker: {error}"))?;
        Ok(Self {
            receiver: Some(receiver),
            stopped,
            worker,
        })
    }

    /// No IPC, allocation, blocking lock or host callback on the coordinator.
    ///
    /// # Errors
    /// Propagates the worker's transport failure or unexpected disconnection.
    pub fn try_next(&self) -> Result<Option<VmmEvent>, String> {
        let receiver = self.receiver.as_ref().ok_or("host-event pump stopped")?;
        match receiver.try_recv() {
            Ok(event) => event.map(Some),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err("host-event worker disconnected".into()),
        }
    }
}

impl Drop for VmmEventPump {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        // Unblock a full queue and wake idle polling. Don't join a thread that
        // may be waiting on AppKit: teardown must not block the coordinator.
        self.receiver.take();
        self.worker.thread().unpark();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Barrier, mpsc::channel};

    #[test]
    fn stalled_host_does_not_block_the_coordinator_or_drop() {
        let entered = Arc::new(Barrier::new(2));
        let signal = entered.clone();
        let (release, wait) = channel();
        let (done, finished) = channel();
        let pump = VmmEventPump::spawn(move || {
            signal.wait();
            wait.recv().unwrap();
            done.send(()).unwrap();
            Ok(Some(VmmEvent::CloseRequested))
        })
        .unwrap();
        entered.wait();
        for _ in 0..1000 {
            assert_eq!(pump.try_next().unwrap(), None);
        }
        drop(pump); // Also returns while the callback is still blocked.
        release.send(()).unwrap();
        finished.recv_timeout(Duration::from_secs(1)).unwrap();
    }

    #[test]
    fn ordered_events_and_transport_errors_survive_backpressure() {
        let (sent, received) = channel();
        let mut index = 0;
        let pump = VmmEventPump::spawn(move || {
            index += 1;
            if index == EVENT_CAPACITY + 1 {
                sent.send(()).unwrap();
            }
            if index <= EVENT_CAPACITY + 8 {
                Ok(Some(VmmEvent::Resize {
                    width: u32::try_from(index).unwrap(),
                    height: 720,
                }))
            } else {
                Err("relay lost".into())
            }
        })
        .unwrap();
        received.recv_timeout(Duration::from_secs(1)).unwrap();
        // The producer has filled the bounded queue; every event still arrives
        // in order once the coordinator resumes draining it.
        for expected in 1..=EVENT_CAPACITY + 8 {
            loop {
                if let Some(event) = pump.try_next().unwrap() {
                    assert_eq!(
                        event,
                        VmmEvent::Resize {
                            width: u32::try_from(expected).unwrap(),
                            height: 720
                        }
                    );
                    break;
                }
                thread::yield_now();
            }
        }
        loop {
            match pump.try_next() {
                Err(error) => {
                    assert_eq!(error, "relay lost");
                    break;
                }
                Ok(None) => thread::yield_now(),
                Ok(Some(event)) => panic!("unexpected event {event:?}"),
            }
        }
    }
}
