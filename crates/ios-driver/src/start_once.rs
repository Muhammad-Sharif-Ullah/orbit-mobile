//! Starting something slow once, however many callers ask and give up meanwhile.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::OwnedMutexGuard;
use tokio::task::AbortHandle;

/// Something slow to start (the helper: seconds on a simulator, minutes the first time on a
/// device). A caller that times out must not end the start: dropping it would kill xcodebuild,
/// and the next caller would begin again. A start that fails after its callers gave up tells the
/// next caller why, instead of silently starting over.
#[derive(Debug)]
pub(crate) struct StartOnce<T, E> {
    /// Held by the task that starts the value until it is done.
    slot: Arc<tokio::sync::Mutex<Option<T>>>,
    state: Arc<Mutex<State<E>>>,
}

#[derive(Debug)]
struct State<E> {
    /// Counts calls of [`StartOnce::take`]: callers from before one are turned away.
    closed: u64,
    starting: Option<AbortHandle>,
    /// The newest failure, how many there were, and up to which one a caller was told.
    error: Option<E>,
    failed: u64,
    told: u64,
}

impl<T, E> Default for StartOnce<T, E> {
    fn default() -> Self {
        let state = State { closed: 0, starting: None, error: None, failed: 0, told: 0 };
        Self { slot: Arc::default(), state: Arc::new(Mutex::new(state)) }
    }
}

impl<T, E> Drop for StartOnce<T, E> {
    fn drop(&mut self) {
        if let Some(start) = lock(&self.state).starting.take() {
            start.abort();
        }
    }
}

/// The state is plain data, valid even if a holder panicked.
fn lock<E>(state: &Mutex<State<E>>) -> MutexGuard<'_, State<E>> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<T: Send + 'static, E: Clone + Send + 'static> StartOnce<T, E> {
    /// The running value, started with `start` when there is none. `None` when it was closed
    /// with [`take`](Self::take) meanwhile. `start` must not own this `StartOnce` (dropping it
    /// is what ends a start nobody needs any more).
    pub async fn get(
        &self,
        start: impl Future<Output = Result<T, E>> + Send + 'static,
    ) -> Result<Option<OwnedMutexGuard<Option<T>>>, E> {
        let (closed, failed) = {
            let st = lock(&self.state);
            (st.closed, st.failed)
        };
        let mut guard = Arc::clone(&self.slot).lock_owned().await;
        {
            let mut st = lock(&self.state);
            if st.closed != closed {
                return Ok(None);
            }
            if guard.is_some() {
                return Ok(Some(guard));
            }
            // It failed while this caller waited, or when nobody was listening.
            if st.failed > failed.min(st.told) {
                st.told = st.failed;
                if let Some(e) = st.error.clone() {
                    return Err(e);
                }
            }
            let state = Arc::clone(&self.state);
            let task = tokio::spawn(async move {
                match start.await {
                    Ok(value) => {
                        *guard = Some(value);
                        Some(guard)
                    }
                    Err(e) => {
                        let mut st = lock(&state);
                        st.error = Some(e);
                        st.failed += 1;
                        None
                    }
                }
            });
            st.starting = Some(task.abort_handle());
            drop(st);
            task
        }
        .await
        .map_or(Ok(None), |started| match started {
            Some(guard) => Ok(Some(guard)),
            None => {
                let mut st = lock(&self.state);
                st.told = st.failed;
                st.error.clone().map_or(Ok(None), Err)
            }
        })
    }

    /// Take the value out, ending a start in progress and turning away everyone waiting for it.
    pub async fn take(&self) -> Option<T> {
        {
            let mut st = lock(&self.state);
            st.closed += 1;
            if let Some(start) = st.starting.take() {
                start.abort();
            }
        }
        self.slot.lock().await.take()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn a_start_survives_the_caller_that_gave_up() {
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let slow = |starts: &Arc<std::sync::atomic::AtomicUsize>| {
            let starts = Arc::clone(starts);
            async move {
                starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(100)).await;
                Ok::<_, String>(7)
            }
        };
        let slot = StartOnce::default();
        let impatient = tokio::time::timeout(Duration::from_millis(10), slot.get(slow(&starts))).await;
        assert!(impatient.is_err());
        assert_eq!(slot.get(slow(&starts)).await.map(|g| g.and_then(|g| *g)), Ok(Some(7)));
        assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 1, "the first start was finished, not repeated");
    }

    #[tokio::test]
    async fn closing_ends_a_start_in_progress() {
        let slot: StartOnce<u8, String> = StartOnce::default();
        let forever = async {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            Ok::<u8, String>(1)
        };
        let _ = tokio::time::timeout(Duration::from_millis(10), slot.get(forever)).await;
        let closed = tokio::time::timeout(Duration::from_secs(1), slot.take()).await;
        assert_eq!(closed, Ok(None));
    }

    async fn impatient<F: Future>(f: F) -> Option<F::Output> {
        tokio::time::timeout(Duration::from_millis(10), f).await.ok()
    }

    #[tokio::test]
    async fn a_failure_nobody_waited_for_is_told_to_the_next_caller() {
        let slot = StartOnce::default();
        let refused = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            Err::<u8, _>("not trusted".to_string())
        };
        assert!(impatient(slot.get(refused)).await.is_none());
        tokio::time::sleep(Duration::from_millis(100)).await;
        let next = slot.get(async { Ok::<u8, String>(1) }).await.map(|_| ());
        assert_eq!(next, Err("not trusted".to_string()), "the reason, not a silent new start");
        assert!(slot.get(async { Ok::<u8, String>(1) }).await.is_ok(), "told once, then tried again");
    }

    #[tokio::test]
    async fn callers_waiting_for_the_same_start_all_get_its_error() {
        let slot = Arc::new(StartOnce::default());
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut callers = tokio::task::JoinSet::new();
        for _ in 0..3 {
            let (slot, starts) = (Arc::clone(&slot), Arc::clone(&starts));
            callers.spawn(async move {
                let start = async move {
                    starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    Err::<u8, _>("locked".to_string())
                };
                slot.get(start).await.map(|_| ())
            });
        }
        while let Some(r) = callers.join_next().await {
            assert_eq!(r.unwrap(), Err("locked".to_string()));
        }
        assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn closing_turns_away_everyone_who_was_waiting() {
        let slot: Arc<StartOnce<u8, String>> = Arc::default();
        let starts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut callers = tokio::task::JoinSet::new();
        for _ in 0..2 {
            let (slot, starts) = (Arc::clone(&slot), Arc::clone(&starts));
            callers.spawn(async move {
                let start = async move {
                    starts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                    Ok::<u8, String>(1)
                };
                let _ = slot.get(start).await;
            });
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        let closed = tokio::time::timeout(Duration::from_secs(1), slot.take()).await;
        assert_eq!(closed, Ok(None));
        let all = async { while callers.join_next().await.is_some() {} };
        assert!(tokio::time::timeout(Duration::from_secs(1), all).await.is_ok(), "nobody starts it again");
        assert_eq!(starts.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn dropping_it_ends_a_start_in_progress() {
        struct Ended(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Ended {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let slot: StartOnce<u8, String> = StartOnce::default();
        let child = Ended(Arc::clone(&ended));
        let start = async move {
            let _child = child;
            tokio::time::sleep(Duration::from_secs(3600)).await;
            Ok::<u8, String>(1)
        };
        assert!(impatient(slot.get(start)).await.is_none());
        drop(slot);
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(ended.load(std::sync::atomic::Ordering::SeqCst), "xcodebuild would be killed here");
    }

    #[tokio::test]
    async fn a_failed_start_is_tried_again() {
        let slot: StartOnce<u8, String> = StartOnce::default();
        assert_eq!(slot.get(async { Err("no".to_string()) }).await.map(|g| g.and_then(|g| *g)), Err("no".to_string()));
        assert_eq!(slot.get(async { Ok::<u8, String>(2) }).await.map(|g| g.and_then(|g| *g)), Ok(Some(2)));
    }
}
