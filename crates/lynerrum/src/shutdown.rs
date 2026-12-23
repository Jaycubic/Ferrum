// SPDX-License-Identifier: AGPL-3.0-only

use std::io;
use std::time::Duration;

use tokio::sync::watch;

/// How long work that has begun may go on after the first signal.
pub const DEADLINE: Duration = Duration::from_secs(25);

/// How often the process has been asked to stop.
#[derive(Clone, Debug)]
pub struct Stop(watch::Receiver<u32>);

impl Stop {
    /// Listening starts at once, not when somebody first waits, so an early signal
    /// is not lost.
    pub fn listen() -> io::Result<Self> {
        let (count, stop) = watch::channel(0);
        let mut signals = Signals::new()?;
        tokio::spawn(async move {
            loop {
                signals.next().await;
                count.send_modify(|count| *count += 1);
            }
        });
        Ok(Self(stop))
    }

    /// For tests, and for whoever stops Lynerrum in another way than by a signal.
    #[cfg(test)]
    pub fn by_hand() -> (watch::Sender<u32>, Self) {
        let (count, stop) = watch::channel(0);
        (count, Self(stop))
    }

    pub fn asked(&self) -> bool {
        *self.0.borrow() > 0
    }

    /// Ends at the first signal.
    pub async fn wait(&self) {
        self.reached(1).await;
    }

    async fn reached(&self, count: u32) {
        let mut stop = self.0.clone();
        if stop.wait_for(|now| *now >= count).await.is_err() {
            // Nobody can ask any more.
            std::future::pending::<()>().await;
        }
    }

    /// Runs `work`, which should end by itself soon after the first signal. It is
    /// cut off at a second signal, or `deadline` after the first.
    pub async fn supervise<T>(
        &self,
        deadline: Duration,
        work: impl Future<Output = T>,
    ) -> Result<T, &'static str> {
        let late = async {
            self.reached(1).await;
            tracing::info!("stopping: signal again to stop at once");
            tokio::time::sleep(deadline).await;
        };
        tokio::select! {
            done = work => Ok(done),
            () = late => Err("stopped before all work was finished: the deadline passed"),
            () = self.reached(2) => Err("stopped before all work was finished: asked twice"),
        }
    }
}

#[cfg(unix)]
struct Signals {
    terminate: tokio::signal::unix::Signal,
    interrupt: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl Signals {
    fn new() -> io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            terminate: signal(SignalKind::terminate())?,
            interrupt: signal(SignalKind::interrupt())?,
        })
    }

    async fn next(&mut self) {
        tokio::select! {
            _ = self.terminate.recv() => {}
            _ = self.interrupt.recv() => {}
        }
    }
}

#[cfg(windows)]
struct Signals(tokio::signal::windows::CtrlC);

#[cfg(windows)]
impl Signals {
    fn new() -> io::Result<Self> {
        tokio::signal::windows::ctrl_c().map(Self)
    }

    async fn next(&mut self) {
        self.0.recv().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: Duration = Duration::from_secs(3_600);

    #[tokio::test]
    async fn work_ends_by_itself_by_deadline_or_at_a_second_signal() {
        let (count, stop) = Stop::by_hand();
        assert_eq!(stop.supervise(LONG, async { 7 }).await, Ok(7));
        assert!(!stop.asked());
        count.send_replace(1);
        assert!(stop.asked());
        let endless = std::future::pending::<()>();
        let late = stop.supervise(Duration::from_millis(20), endless).await;
        assert!(late.unwrap_err().contains("deadline"));
        count.send_replace(2);
        let endless = std::future::pending::<()>();
        let twice = stop.supervise(LONG, endless).await;
        assert!(twice.unwrap_err().contains("twice"));
    }
}
