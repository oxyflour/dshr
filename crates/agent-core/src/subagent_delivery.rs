use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    time::{Duration, Instant},
};

use dshr_agent_core::{Cancellation, Session};
use serde_json::Value;

const PENDING: u8 = 0;
const CLAIMED: u8 = 1;
const WITHDRAWN: u8 = 2;

pub(crate) struct Delivery {
    message: Value,
    state: Arc<AtomicU8>,
    receipt: Sender<io::Result<()>>,
    sender: Option<Cancellation>,
}

pub(crate) struct Receipt {
    state: Arc<AtomicU8>,
    result: Receiver<io::Result<()>>,
}

pub(crate) struct ChildInbox(pub(crate) Receiver<Delivery>);

impl ChildInbox {
    pub(crate) fn drain(
        &self,
        session: &mut Session,
        idle: bool,
        signal: &Cancellation,
    ) -> io::Result<()> {
        for delivery in self.0.try_iter() {
            delivery.commit(session, idle, signal)?;
        }
        Ok(())
    }
}

impl Delivery {
    pub(crate) fn new(message: Value) -> (Self, Receipt) {
        let state = Arc::new(AtomicU8::new(PENDING));
        let (receipt, result) = mpsc::channel();
        (
            Self {
                message,
                state: state.clone(),
                receipt,
                sender: None,
            },
            Receipt { state, result },
        )
    }

    pub(crate) fn from_sender(message: Value, signal: &Cancellation) -> (Self, Receipt) {
        let (mut delivery, receipt) = Self::new(message);
        delivery.sender = Some(signal.clone());
        (delivery, receipt)
    }

    pub(crate) fn commit(
        self,
        child: &mut Session,
        idle: bool,
        signal: &Cancellation,
    ) -> io::Result<bool> {
        if signal.is_cancelled()
            || self.sender.as_ref().is_some_and(Cancellation::is_cancelled)
            || self
                .state
                .compare_exchange(PENDING, CLAIMED, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return Ok(false);
        }
        let result = child.accept_delegated_message(self.message, idle);
        let receipt = result
            .as_ref()
            .map(|_| ())
            .map_err(|error| io::Error::new(error.kind(), error.to_string()));
        let _ = self.receipt.send(receipt);
        result.map(|()| true)
    }
}

impl Receipt {
    /// A disconnected mailbox can be reopened only if nobody started committing.
    pub(crate) fn wait(self, signal: &Cancellation, deadline: Instant) -> io::Result<bool> {
        self.wait_while(signal, deadline, || Ok(()))
    }

    pub(crate) fn wait_while(
        self,
        signal: &Cancellation,
        deadline: Instant,
        mut checkpoint: impl FnMut() -> io::Result<()>,
    ) -> io::Result<bool> {
        loop {
            match self.result.recv_timeout(Duration::from_millis(20)) {
                Ok(result) => return result.map(|()| true),
                Err(RecvTimeoutError::Disconnected) => {
                    return if self.withdraw() {
                        Ok(false)
                    } else {
                        Err(io::Error::other(
                            "subagent message durability could not be confirmed",
                        ))
                    };
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
            if (signal.is_cancelled() || Instant::now() >= deadline) && self.withdraw() {
                signal.check()?;
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "subagent did not reach an input checkpoint before the delivery deadline",
                ));
            }
            if let Err(error) = checkpoint()
                && self.withdraw()
            {
                return Err(error);
            }
        }
    }

    fn withdraw(&self) -> bool {
        self.state
            .compare_exchange(PENDING, WITHDRAWN, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
}
