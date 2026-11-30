//! Runs conversations in parallel. The web chat is a conversation with a task of its own (see
//! `web::worker`); webhook runs wait in a queue of their own and are started here, each as a
//! task of its own, so that a long run no longer blocks the chat (or the other way round).
//!
//! At most `AGENT_MAX_PARALLEL` conversations work at the same time. Runs may only use all
//! but one of those slots (when there is more than one), so that the chat always has one
//! free for its next message.

use super::hook_run::{self, Job, Run, Running, Task};
use crate::factory::Factory;
use crate::harness::Context;
use crate::hooks;
use crate::sessions::Store;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, TryAcquireError};

/// Why a run could not be queued.
#[derive(Debug, PartialEq)]
pub enum Enqueue<E> {
    /// [`hooks::MAX_QUEUE`] runs are waiting already.
    Full,
    /// Making the job failed.
    Failed(E),
}

pub struct Manager {
    factory: Arc<Factory>,
    store: Store,
    /// Every conversation that works holds one slot; runs also hold one of `run_slots`.
    slots: Arc<Semaphore>,
    run_slots: Arc<Semaphore>,
    max: usize,
    jobs: Mutex<VecDeque<Job>>,
    jobs_ready: Notify,
    running: Running,
}

impl Manager {
    /// A manager that lets `max` conversations work at once.
    pub fn new(factory: Arc<Factory>, store: Store, max: usize) -> Arc<Self> {
        let max = max.max(1);
        Arc::new(Self {
            factory,
            store,
            slots: Arc::new(Semaphore::new(max)),
            run_slots: Arc::new(Semaphore::new(max.saturating_sub(1).max(1))),
            max,
            jobs: Mutex::default(),
            jobs_ready: Notify::new(),
            running: Mutex::default(),
        })
    }

    pub fn max(&self) -> usize {
        self.max
    }

    /// Queues the job `make` returns, unless too many are waiting; the position in the queue.
    /// `make` sees the queue and runs under its lock, so that a queued run's session exists as
    /// soon as the run is in the queue and the limit holds.
    pub fn enqueue<E>(&self, make: impl FnOnce(&VecDeque<Job>) -> Result<Job, E>) -> Result<usize, Enqueue<E>> {
        let mut jobs = self.jobs.lock().unwrap();
        if jobs.len() >= hooks::MAX_QUEUE {
            return Err(Enqueue::Full);
        }
        let job = make(&jobs).map_err(Enqueue::Failed)?;
        jobs.push_back(job);
        let position = jobs.len();
        drop(jobs);
        self.jobs_ready.notify_one();
        Ok(position)
    }

    /// How many runs wait for a slot.
    pub fn queued(&self) -> usize {
        self.jobs.lock().unwrap().len()
    }

    /// The sessions whose decision is queued.
    pub fn deciding(&self) -> Vec<String> {
        let jobs = self.jobs.lock().unwrap();
        let resumes = jobs.iter().filter(|job| matches!(job.task, Task::Resume { .. }));
        resumes.map(|job| job.session_id.clone()).collect()
    }

    /// The sessions of the runs that work right now.
    pub fn running(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.running.lock().unwrap().keys().cloned().collect();
        ids.sort();
        ids
    }

    /// The run of session `id`, if it works right now.
    pub fn run(&self, id: &str) -> Option<Arc<Run>> {
        self.running.lock().unwrap().get(id).cloned()
    }

    /// Whether anything is queued or running.
    pub fn busy(&self) -> bool {
        self.queued() > 0 || !self.running.lock().unwrap().is_empty()
    }

    /// A slot for a conversation that works now. `waiting` is called first when all are
    /// taken, so that the page can say so.
    pub async fn slot(&self, waiting: impl FnOnce()) -> Option<OwnedSemaphorePermit> {
        match self.slots.clone().try_acquire_owned() {
            Ok(permit) => Some(permit),
            Err(TryAcquireError::NoPermits) => {
                waiting();
                self.slots.clone().acquire_owned().await.ok()
            }
            Err(TryAcquireError::Closed) => None,
        }
    }

    /// Starts the queued runs as slots become free, each in a task of its own. `changed` is
    /// called whenever a run ends. Never returns.
    pub async fn dispatch(self: Arc<Self>, changed: Arc<dyn Fn() + Send + Sync>) {
        loop {
            while self.queued() == 0 {
                self.jobs_ready.notified().await;
            }
            // The run takes its slots before it leaves the queue, so it counts as waiting until it works.
            let (Ok(run_slot), Ok(slot)) = (
                self.run_slots.clone().acquire_owned().await,
                self.slots.clone().acquire_owned().await,
            ) else {
                return;
            };
            let Some(job) = self.jobs.lock().unwrap().pop_front() else {
                continue;
            };
            let (manager, changed) = (self.clone(), changed.clone());
            tokio::spawn(async move {
                let isolated = Context::from_env().isolated;
                hook_run::execute(&manager.factory, &manager.store, job, isolated, &manager.running).await;
                drop((run_slot, slot));
                changed();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::hooks::{Hook, Writes};
    use rig_core::test_utils::{MockCompletionModel, MockStreamEvent};
    use std::time::Duration;

    fn manager(max: usize) -> Arc<Manager> {
        let dir = std::env::temp_dir().join(format!("agent_manager_{}_{max}", std::process::id()));
        let model = MockCompletionModel::from_stream_turns(Vec::<Vec<MockStreamEvent>>::new());
        let config = Config::load_from(&dir.join("settings.json")).unwrap();
        Manager::new(Factory::for_test(config, model.into(), dir.clone()), Store::new(dir), max)
    }

    fn job(id: &str) -> Job {
        let hook = Hook {
            name: "h".into(),
            token_hash: String::new(),
            template: "t".into(),
            tools: vec![],
            skills: vec![],
            hosts: vec![],
            writes: Writes::Approve,
            agent: None,
            callback_url: None,
            enabled: true,
            timeout_minutes: 1,
        };
        Job { hook, session_id: id.into(), task: Task::Start("go".into()) }
    }

    #[test]
    fn runs_wait_in_a_limited_queue() {
        let manager = manager(4);
        for n in 1..=hooks::MAX_QUEUE {
            assert_eq!(manager.enqueue(|_| Ok::<_, ()>(job(&format!("s{n}")))), Ok(n));
        }
        assert_eq!(manager.enqueue(|_| Ok::<_, ()>(job("x"))), Err(Enqueue::Full));
        assert_eq!(manager.queued(), hooks::MAX_QUEUE);
        assert!(manager.deciding().is_empty()); // only decisions on paused runs count
        assert!(manager.busy());
        // A job that can't be made takes no place.
        let fresh = self::manager(2);
        assert_eq!(fresh.enqueue(|_| Err::<Job, _>("disk full")), Err(Enqueue::Failed("disk full")));
        assert!(!fresh.busy());
    }

    /// The chat has a slot of its own: runs never take the last one (unless it is the only one).
    #[tokio::test]
    async fn runs_leave_a_slot_for_the_chat() {
        for (max, run_slots) in [(1, 1), (2, 1), (4, 3)] {
            let manager = manager(max);
            assert_eq!((manager.max(), manager.run_slots.available_permits()), (max, run_slots));
        }
        let manager = manager(2);
        let chat = manager.slot(|| panic!("a slot is free")).await.unwrap();
        let mut waited = false;
        // The second slot is free as well; a third conversation has to wait.
        let second = manager.slot(|| waited = true).await.unwrap();
        assert!(!waited);
        let mut third = Box::pin(manager.slot(|| waited = true));
        assert!(tokio::time::timeout(Duration::from_millis(50), &mut third).await.is_err());
        drop(chat);
        assert!(tokio::time::timeout(Duration::from_secs(1), third).await.unwrap().is_some());
        assert!(waited);
        drop(second);
    }
}
