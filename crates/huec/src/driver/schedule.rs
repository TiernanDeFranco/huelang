use std::{
    collections::BTreeSet,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
};

pub(super) enum Outcome<T> {
    Finished(T),
    Skipped(usize),
}

struct Queue {
    ready: BTreeSet<usize>,
    remaining: Vec<usize>,
    dependents: Vec<Vec<usize>>,
    blocked_by: Vec<Option<usize>>,
}

impl Queue {
    fn new(dependencies: &[Vec<usize>]) -> Self {
        let mut queue = Self {
            ready: BTreeSet::new(),
            remaining: dependencies.iter().map(Vec::len).collect(),
            dependents: vec![Vec::new(); dependencies.len()],
            blocked_by: vec![None; dependencies.len()],
        };
        for (target, prerequisites) in dependencies.iter().enumerate() {
            if prerequisites.is_empty() {
                queue.ready.insert(target);
            }
            for &prerequisite in prerequisites {
                queue.dependents[prerequisite].push(target);
            }
        }
        queue
    }

    fn complete(&mut self, target: usize, success: bool) {
        for &dependent in &self.dependents[target] {
            if !success {
                let blocked = &mut self.blocked_by[dependent];
                *blocked = Some(blocked.map_or(target, |previous| previous.min(target)));
            }
            self.remaining[dependent] -= 1;
            if self.remaining[dependent] == 0 {
                self.ready.insert(dependent);
            }
        }
    }
}

/// Build verified graph nodes as soon as their prerequisites succeed. Each
/// active target reserves workers for the phases it can parallelize.
pub(super) fn run<T: Send>(
    dependencies: &[Vec<usize>],
    limits: &[usize],
    jobs: usize,
    build: impl Fn(usize, usize) -> (T, bool) + Sync,
) -> Vec<Outcome<T>> {
    let mut queue = Queue::new(dependencies);
    let mut outcomes: Vec<_> = (0..dependencies.len()).map(|_| None).collect();
    thread::scope(|scope| {
        let (completed, results) = mpsc::channel();
        let mut free = jobs;
        loop {
            while free != 0 && !queue.ready.is_empty() {
                let share = free.div_ceil(queue.ready.len().min(free));
                let target = queue.ready.pop_first().unwrap();
                if let Some(dependency) = queue.blocked_by[target] {
                    outcomes[target] = Some(Outcome::Skipped(dependency));
                    queue.complete(target, false);
                    continue;
                }
                let workers = share.min(limits[target]);
                if free == jobs && (queue.ready.is_empty() || workers == jobs) {
                    let (report, success) = build(target, workers);
                    outcomes[target] = Some(Outcome::Finished(report));
                    queue.complete(target, success);
                    continue;
                }
                free -= workers;
                let build = &build;
                let completed = completed.clone();
                scope.spawn(move || {
                    let result = catch_unwind(AssertUnwindSafe(|| build(target, workers)));
                    let _ = completed.send((target, workers, result));
                });
            }
            if free == jobs {
                break;
            }
            let (target, workers, result) = results.recv().expect("build worker result");
            let (report, success) = result.unwrap_or_else(|panic| resume_unwind(panic));
            free += workers;
            outcomes[target] = Some(Outcome::Finished(report));
            queue.complete(target, success);
        }
    });
    outcomes
        .into_iter()
        .map(|outcome| outcome.expect("all targets in the validated graph completed"))
        .collect()
}

/// Run independent indexed jobs without waiting for a slow peer in a batch.
/// Name/output ordering and error priority follow the original input indices.
/// Once a worker reports an error, stop taking new work; already claimed jobs
/// are joined before returning, so the caller cannot publish partial output.
pub(super) fn run_indexed<T: Send, E: Send>(
    count: usize,
    jobs: usize,
    build: impl Fn(usize) -> Result<T, E> + Sync,
) -> Result<Vec<T>, E> {
    assert!(jobs > 0);
    let workers = count.min(jobs);
    if workers <= 1 {
        return (0..count).map(build).collect();
    }
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let completed = thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let next = &next;
                let failed = &failed;
                let build = &build;
                scope.spawn(move || {
                    let mut completed = Vec::new();
                    while !failed.load(Ordering::Acquire) {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        if index >= count {
                            break;
                        }
                        // A claimed index must complete even if a later index
                        // has failed: every lower-index failure stays observable.
                        let result = build(index);
                        if result.is_err() {
                            failed.store(true, Ordering::Release);
                        }
                        completed.push((index, result));
                    }
                    completed
                })
            })
            .collect();
        let mut completed = Vec::with_capacity(count);
        for handle in handles {
            completed.extend(handle.join().expect("indexed worker completed"));
        }
        completed
    });
    let mut completed = completed;
    completed.sort_unstable_by_key(|(index, _)| *index);
    let result: Result<Vec<_>, _> = completed
        .into_iter()
        .map(|(_, result)| result)
        .collect();
    if let Ok(values) = &result {
        assert_eq!(values.len(), count, "all successful jobs completed");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{Outcome, run, run_indexed};
    use std::{
        sync::{
            Barrier, Mutex, mpsc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    #[test]
    fn a_ready_dependent_can_start_while_an_independent_root_is_running() {
        let (unblock, blocked) = mpsc::channel();
        let blocked = Mutex::new(blocked);
        let outcomes = run(&[vec![], vec![], vec![0]], &[2; 3], 2, |target, workers| {
            assert_eq!(workers, 1);
            match target {
                1 => blocked
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap(),
                2 => unblock.send(()).unwrap(),
                _ => {}
            }
            (target, true)
        });
        assert!(matches!(
            outcomes.as_slice(),
            [
                Outcome::Finished(0),
                Outcome::Finished(1),
                Outcome::Finished(2)
            ]
        ));
    }

    #[test]
    fn a_failure_blocks_its_dependents_and_keeps_independent_work_ready() {
        let outcomes = run(
            &[vec![], vec![0], vec![], vec![2]],
            &[2; 4],
            2,
            |target, _| {
                assert_ne!(target, 1);
                (target, target != 0)
            },
        );
        assert!(matches!(
            outcomes.as_slice(),
            [
                Outcome::Finished(0),
                Outcome::Skipped(0),
                Outcome::Finished(2),
                Outcome::Finished(3)
            ]
        ));
    }
    #[test]
    fn indexed_worker_reuses_idle_slot_before_slow_job_finishes() {
        let (unblock, blocked) = mpsc::channel();
        let blocked = Mutex::new(blocked);
        let active = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let result = run_indexed(4, 2, |index| {
            let now = active.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            match index {
                0 => blocked
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap(),
                2 => unblock.send(()).unwrap(),
                _ => {}
            }
            active.fetch_sub(1, Ordering::SeqCst);
            Ok::<_, usize>(index)
        });
        assert_eq!(result, Ok(vec![0, 1, 2, 3]));
        assert_eq!(peak.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn indexed_worker_joins_started_jobs_and_reports_earliest_error() {
        let barrier = Barrier::new(2);
        let started = AtomicUsize::new(0);
        let finished = AtomicUsize::new(0);
        let result = run_indexed(8, 2, |index| {
            started.fetch_add(1, Ordering::SeqCst);
            assert!(index < 2, "no new jobs after either failure");
            barrier.wait();
            finished.fetch_add(1, Ordering::SeqCst);
            Err::<(), _>(index)
        });
        assert_eq!(result, Err(0));
        assert_eq!(started.load(Ordering::SeqCst), 2);
        assert_eq!(finished.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn indexed_worker_serial_and_empty_work_keep_exact_order() {
        assert_eq!(run_indexed(0, 4, |_| Ok::<_, ()>(1)), Ok(vec![]));
        let seen = Mutex::new(Vec::new());
        let result = run_indexed(5, 1, |index| {
            seen.lock().unwrap().push(index);
            if index == 2 { Err(index) } else { Ok(index) }
        });
        assert_eq!(result, Err(2));
        assert_eq!(seen.into_inner().unwrap(), vec![0, 1, 2]);
    }

}
