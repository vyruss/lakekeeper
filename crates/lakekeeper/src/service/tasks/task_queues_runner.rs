use std::{collections::HashMap, sync::Arc};

use futures::future::BoxFuture;

#[cfg(feature = "router")]
use crate::service::tasks::task_drain::{DrainSettings, wait_for_stop_and_drain};
use crate::{
    CancellationToken,
    service::tasks::{
        TaskQueueName,
        queue_metrics::init_timed_out_attempts,
        task_drain::{ArcTaskRunnerControl, run_as_worker},
    },
};

/// Infinitely running task worker loop function that polls tasks from a queue and
/// processes. Accepts a cancellation token for graceful shutdown.
///
/// A worker runs one task at a time: it finishes a task before it picks or polls again. A task
/// it picked counts as running until then, or until its future ends; a drain of the process
/// waits for it. Pick or poll inside the returned future: a task spawned from it is outside the
/// worker, so its picks are neither gated by a drain nor counted. Inside the returned future,
/// [`drain_token`](super::drain_token) is cancelled when the process starts to drain.
pub type TaskQueueWorkerFn = Arc<
    dyn Fn(tokio_util::sync::CancellationToken) -> BoxFuture<'static, ()> + Send + Sync + 'static,
>;

#[derive(Clone)]
pub(super) struct QueueWorkerConfig {
    pub(super) worker_fn: TaskQueueWorkerFn,
    /// Number of workers that run locally for this queue
    pub(super) num_workers: usize,
}

impl std::fmt::Debug for QueueWorkerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QueueWorkerConfig")
            .field("worker_fn", &"Fn(...)")
            .field("num_workers", &self.num_workers)
            .finish()
    }
}

/// Runner for task queues that manages the worker processes
#[derive(Debug, Clone)]
pub struct TaskQueuesRunner {
    pub(super) registered_queues: Arc<HashMap<&'static TaskQueueName, QueueWorkerConfig>>,
    pub(super) cancellation_token: CancellationToken,
    pub(super) control: ArcTaskRunnerControl,
}

/// A running worker of a queue.
struct WorkerInfo {
    queue_name: &'static TaskQueueName,
    worker_id: usize,
    handle: tokio::task::JoinHandle<()>,
}

impl TaskQueuesRunner {
    /// Lets a drain of `control` stop these workers from picking.
    #[cfg(feature = "router")]
    #[must_use]
    pub(crate) fn with_control(self, control: ArcTaskRunnerControl) -> Self {
        Self { control, ..self }
    }

    /// Runs one task at a time across the workers of all queues, in turn with the other work
    /// that locks `turn`: a worker locks `turn` before it picks and holds it while it runs the
    /// task it picked. A worker that waits for `turn` picks nothing once the runner is
    /// cancelled. For a process whose tasks share one database session with its other work.
    #[must_use]
    pub fn one_task_at_a_time(self, turn: Arc<tokio::sync::Mutex<()>>) -> Self {
        // A second call keeps the first turn.
        let _ = self
            .control
            .turn
            .set((turn, self.cancellation_token.clone()));
        self
    }

    /// Waits until the workers ran no task for `after`, then stops them from picking and waits
    /// until no picked task runs. Returns at once when the runner is cancelled. Cancel the
    /// runner after it returns to stop its workers.
    #[cfg(feature = "router")]
    pub fn drain_when_idle(&self, after: std::time::Duration) -> impl Future<Output = ()> + use<> {
        let (control, cancellation_token) =
            (Arc::clone(&self.control), self.cancellation_token.clone());
        async move {
            let settings = DrainSettings {
                drain_timeout: std::time::Duration::ZERO,
                idle_exit_after: Some(after),
                max_lifetime: None,
            };
            let (_no_sender, mut no_signals) = tokio::sync::mpsc::unbounded_channel();
            wait_for_stop_and_drain(&control, settings, &mut no_signals, &cancellation_token).await;
        }
    }

    fn spawn_worker(
        &self,
        queue_name: &'static TaskQueueName,
        worker_id: usize,
        queue: &QueueWorkerConfig,
    ) -> WorkerInfo {
        let worker = (queue.worker_fn)(self.cancellation_token.clone());
        WorkerInfo {
            queue_name,
            worker_id,
            handle: tokio::task::spawn(run_as_worker(Arc::clone(&self.control), worker)),
        }
    }

    /// Runs all registered task queue workers and monitors them, restarting any that exit.
    /// Accepts a cancellation token for graceful shutdown.
    pub async fn run_queue_workers(self, restart_workers: bool) {
        let mut workers = Vec::new();
        let registered_queues = Arc::clone(&self.registered_queues);

        // Initialize all workers
        for (queue_name, queue) in registered_queues.iter() {
            tracing::info!(
                "Starting {} workers for task queue `{queue_name}`.",
                queue.num_workers
            );
            if queue.num_workers > 0 {
                init_timed_out_attempts(queue_name);
            }

            for worker_id in 0..queue.num_workers {
                tracing::debug!(
                    "Starting `{queue_name}` worker {} ({}/{})",
                    worker_id,
                    worker_id + 1,
                    queue.num_workers
                );
                workers.push(self.spawn_worker(queue_name, worker_id, queue));
            }
        }

        // Main worker monitoring loop
        loop {
            if workers.is_empty() {
                return;
            }

            // Wait for any worker to complete
            let mut_handles: Vec<_> = workers.iter_mut().map(|w| &mut w.handle).collect();
            let (result, index, _) = futures::future::select_all(mut_handles).await;

            // Get the completed worker's info
            let worker = workers.swap_remove(index);
            self.log_worker_end(&worker, &result, restart_workers);

            // Restart the worker only if cancellation hasn't been requested
            if restart_workers && !self.cancellation_token.is_cancelled() {
                if let Some(queue) = registered_queues.get(worker.queue_name) {
                    tracing::debug!(
                        "Restarting task queue {} worker {}",
                        worker.queue_name,
                        worker.worker_id
                    );
                    workers.push(self.spawn_worker(worker.queue_name, worker.worker_id, queue));
                }
            } else if self.cancellation_token.is_cancelled() {
                tracing::info!(
                    "Cancellation requested, not restarting task queue {} worker {}",
                    worker.queue_name,
                    worker.worker_id
                );
            }
        }
    }

    fn log_worker_end(
        &self,
        worker: &WorkerInfo,
        result: &Result<(), tokio::task::JoinError>,
        restart_workers: bool,
    ) {
        let log_msg_suffix = if restart_workers {
            "Restarting worker"
        } else {
            "Restarting worker disabled"
        };

        match result {
            Ok(()) if !self.cancellation_token.is_cancelled() => tracing::warn!(
                "Task queue {} worker {} finished. {log_msg_suffix}",
                worker.queue_name,
                worker.worker_id
            ),
            Ok(()) => tracing::info!(
                "Task queue {} worker {} finished gracefully after cancellation.",
                worker.queue_name,
                worker.worker_id
            ),
            Err(e) => {
                if e.is_panic() {
                    tracing::error!(
                        ?e,
                        "Task queue {} worker {} panicked. {log_msg_suffix}",
                        worker.queue_name,
                        worker.worker_id
                    );
                } else if e.is_cancelled() {
                    tracing::warn!(
                        ?e,
                        "Task queue {} worker {} was cancelled.",
                        worker.queue_name,
                        worker.worker_id
                    );
                } else {
                    tracing::error!(
                        ?e,
                        "Task queue {} worker {} failed to join. {log_msg_suffix}",
                        worker.queue_name,
                        worker.worker_id
                    );
                }
            }
        }
    }
}

#[cfg(all(test, feature = "router"))]
mod tests {
    use std::{
        sync::{
            LazyLock,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use axum_prometheus::metrics;

    use super::*;
    use crate::service::tasks::{
        drain_token,
        task_drain::{admit_pick, end_task},
    };

    static QUEUE_NAME: LazyLock<TaskQueueName> = LazyLock::new(|| TaskQueueName::new("test"));
    static QUEUE_WITHOUT_WORKERS: LazyLock<TaskQueueName> =
        LazyLock::new(|| TaskQueueName::new("test-without-workers"));

    #[tokio::test]
    async fn a_drain_fires_the_drain_token_of_the_workers() {
        let worker_fn: TaskQueueWorkerFn =
            Arc::new(|_| Box::pin(async { drain_token().cancelled().await }));
        let runner = TaskQueuesRunner {
            registered_queues: Arc::new(HashMap::from([(
                &*QUEUE_NAME,
                QueueWorkerConfig {
                    worker_fn,
                    num_workers: 1,
                },
            )])),
            cancellation_token: CancellationToken::new(),
            control: ArcTaskRunnerControl::default(),
        };
        let control = ArcTaskRunnerControl::default();
        let runner = runner.with_control(Arc::clone(&control));
        control.stop_picking();
        tokio::time::timeout(Duration::from_secs(5), runner.run_queue_workers(false))
            .await
            .expect("the worker sees the drain");
    }

    /// A runner of `workers` workers of `worker_fn`.
    fn runner(worker_fn: TaskQueueWorkerFn, workers: usize) -> TaskQueuesRunner {
        TaskQueuesRunner {
            registered_queues: Arc::new(HashMap::from([(
                &*QUEUE_NAME,
                QueueWorkerConfig {
                    worker_fn,
                    num_workers: workers,
                },
            )])),
            cancellation_token: CancellationToken::new(),
            control: ArcTaskRunnerControl::default(),
        }
    }

    /// A runner of `workers` workers of `worker_fn` that runs one task at a time.
    fn one_at_a_time(worker_fn: TaskQueueWorkerFn, workers: usize) -> TaskQueuesRunner {
        runner(worker_fn, workers).one_task_at_a_time(Arc::default())
    }

    #[tokio::test]
    async fn a_runner_that_runs_one_task_at_a_time_never_runs_two() {
        let running = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let (in_worker, most_in_worker) = (Arc::clone(&running), Arc::clone(&most));
        let worker_fn: TaskQueueWorkerFn = Arc::new(move |_| {
            let (running, most) = (Arc::clone(&in_worker), Arc::clone(&most_in_worker));
            Box::pin(async move {
                for _ in 0..3 {
                    end_task();
                    admit_pick().await.expect("the gate is open").task_picked();
                    most.fetch_max(running.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    running.fetch_sub(1, Ordering::SeqCst);
                }
                end_task();
            })
        });
        tokio::time::timeout(
            Duration::from_secs(5),
            one_at_a_time(worker_fn, 3).run_queue_workers(false),
        )
        .await
        .expect("the workers end");
        assert_eq!(most.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_turn_passes_on_when_a_pick_finds_nothing_a_task_ends_or_a_worker_ends() {
        let worker_fn: TaskQueueWorkerFn = Arc::new(|_| {
            Box::pin(async {
                drop(admit_pick().await.expect("the gate is open"));
                admit_pick().await.expect("the gate is open").task_picked();
                end_task();
                admit_pick().await.expect("the gate is open").task_picked();
            })
        });
        tokio::time::timeout(
            Duration::from_secs(5),
            one_at_a_time(worker_fn, 2).run_queue_workers(false),
        )
        .await
        .expect("every worker gets the turn");
    }

    #[tokio::test]
    async fn a_worker_waits_while_other_work_holds_the_turn_and_picks_nothing_once_cancelled() {
        let turn = Arc::new(tokio::sync::Mutex::new(()));
        let other_work = Arc::clone(&turn).lock_owned().await;
        let picked = Arc::new(AtomicUsize::new(0));
        let in_worker = Arc::clone(&picked);
        let worker_fn: TaskQueueWorkerFn = Arc::new(move |_| {
            let picked = Arc::clone(&in_worker);
            Box::pin(async move {
                if let Some(permit) = admit_pick().await {
                    permit.task_picked();
                    picked.fetch_add(1, Ordering::SeqCst);
                }
            })
        });
        let runner = runner(worker_fn, 1).one_task_at_a_time(turn);
        let cancel = runner.cancellation_token.clone();
        let workers = tokio::spawn(runner.run_queue_workers(false));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            picked.load(Ordering::SeqCst),
            0,
            "no pick while other work holds the turn"
        );
        cancel.cancel();
        tokio::time::timeout(Duration::from_secs(5), workers)
            .await
            .expect("the waiting worker ends once the runner is cancelled")
            .expect("the runner ends");
        drop(other_work);
        assert_eq!(picked.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_runner_drains_once_its_workers_ran_no_task_for_the_idle_time() {
        let worker_fn: TaskQueueWorkerFn = Arc::new(|_| {
            Box::pin(async {
                admit_pick().await.expect("the gate is open").task_picked();
                tokio::time::sleep(Duration::from_secs(90)).await;
                end_task();
                drain_token().cancelled().await;
            })
        });
        let runner = runner(worker_fn, 1);
        let start = tokio::time::Instant::now();
        let drained = runner.drain_when_idle(Duration::from_secs(60));
        tokio::time::timeout(
            Duration::from_secs(600),
            futures::future::join(runner.run_queue_workers(false), drained),
        )
        .await
        .expect("the runner drains and its worker ends");
        assert_eq!(
            start.elapsed(),
            Duration::from_secs(150),
            "the task ran 90s, then 60s idle"
        );
    }

    #[tokio::test]
    async fn queues_with_workers_report_zero_timed_out_attempts() {
        let recorder =
            axum_prometheus::metrics_exporter_prometheus::PrometheusBuilder::new().build_recorder();
        let _local_recorder = metrics::set_default_local_recorder(&recorder);
        let worker_fn: TaskQueueWorkerFn = Arc::new(|_| Box::pin(async {}));
        let runner = TaskQueuesRunner {
            registered_queues: Arc::new(HashMap::from([
                (
                    &*QUEUE_NAME,
                    QueueWorkerConfig {
                        worker_fn: Arc::clone(&worker_fn),
                        num_workers: 1,
                    },
                ),
                (
                    &*QUEUE_WITHOUT_WORKERS,
                    QueueWorkerConfig {
                        worker_fn,
                        num_workers: 0,
                    },
                ),
            ])),
            cancellation_token: CancellationToken::new(),
            control: ArcTaskRunnerControl::default(),
        };
        tokio::time::timeout(Duration::from_secs(5), runner.run_queue_workers(false))
            .await
            .expect("the worker ends");

        let counted: Vec<_> = recorder
            .handle()
            .render()
            .lines()
            .filter(|line| line.starts_with("lakekeeper_task_queue_timed_out_attempts_total"))
            .map(str::to_string)
            .collect();
        assert_eq!(
            counted,
            vec![r#"lakekeeper_task_queue_timed_out_attempts_total{queue_name="test"} 0"#]
        );
    }
}
