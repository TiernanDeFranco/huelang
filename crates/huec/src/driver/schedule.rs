use std::{
    collections::BTreeSet,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::mpsc,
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

#[cfg(test)]
mod tests {
    use super::{Outcome, run};
    use std::{
        sync::{Mutex, mpsc},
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
}
