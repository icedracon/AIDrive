// A generic supervisor: an ordered list of services, each a child process
// with a readiness check. A service starts only once every service before it
// is healthy; a crashed or hung one is restarted with exponential backoff.
// Nothing here knows what PostgreSQL or the API are, so more services can be
// added to the list without touching this file.
use std::{
    process::{Child, Command},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

pub type Hook = Box<dyn Fn() -> Result<(), String> + Send + Sync>;

pub struct Service {
    pub name: String,
    // Runs before every start; first-run setup belongs here.
    pub prepare: Hook,
    pub command: Box<dyn Fn() -> Result<Command, String> + Send + Sync>,
    // Readiness of the running process, given its pid.
    pub ready: Box<dyn Fn(u32) -> Result<(), String> + Send + Sync>,
    // Once per start, after the first successful readiness check.
    pub after_ready: Hook,
    pub stop: Box<dyn Fn(&mut Child) + Send + Sync>,
    pub start_timeout: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Waiting(String),
    Starting(String),
    Healthy,
    Failing(String),
    Stopped,
}

#[derive(Clone, Debug)]
pub struct Status {
    pub name: String,
    pub state: State,
}

pub fn all_healthy(statuses: &[Status]) -> bool {
    !statuses.is_empty() && statuses.iter().all(|s| s.state == State::Healthy)
}

// The first service that is not healthy, in words for the tray.
pub fn summary(statuses: &[Status]) -> String {
    match statuses.iter().find(|s| s.state != State::Healthy) {
        None => crate::brand::Labels::current().running,
        Some(s) => match &s.state {
            State::Waiting(why) | State::Starting(why) | State::Failing(why) => why.clone(),
            State::Stopped => format!("{} is stopped", s.name),
            State::Healthy => unreachable!(),
        },
    }
}

enum Request {
    Restart,
    Stop(Sender<()>),
}

#[derive(Clone)]
pub struct Supervisor {
    tx: Sender<Request>,
    statuses: Arc<Mutex<Vec<Status>>>,
}

struct Slot {
    child: Option<Child>,
    // The program the child runs, to explain how it ended.
    program: std::path::PathBuf,
    state: State,
    failures: u32,
    retry_at: Option<Instant>,
    started_at: Instant,
    healthy_since: Option<Instant>,
    unhealthy_since: Option<Instant>,
    after_ready_done: bool,
}

const TICK: Duration = Duration::from_secs(1);
// A healthy service that stops answering for this long is restarted.
const HUNG_AFTER: Duration = Duration::from_secs(45);
// This long healthy forgives earlier crashes, so backoff starts over.
const STABLE_AFTER: Duration = Duration::from_secs(120);

fn backoff(failures: u32) -> Duration {
    Duration::from_secs((1u64 << failures.saturating_sub(1).min(6)).min(60))
}

impl Supervisor {
    pub fn start(
        services: Vec<Service>,
        on_change: impl Fn(&[Status]) + Send + 'static,
    ) -> Supervisor {
        let statuses = Arc::new(Mutex::new(
            services
                .iter()
                .map(|s| Status {
                    name: s.name.clone(),
                    state: State::Stopped,
                })
                .collect::<Vec<_>>(),
        ));
        let (tx, rx) = mpsc::channel();
        let shared = statuses.clone();
        thread::Builder::new()
            .name("supervisor".into())
            .spawn(move || run(services, rx, shared, on_change))
            .expect("supervisor thread");
        Supervisor { tx, statuses }
    }

    pub fn statuses(&self) -> Vec<Status> {
        self.statuses.lock().unwrap().clone()
    }

    pub fn restart(&self) {
        let _ = self.tx.send(Request::Restart);
    }

    // Stops every service, last first, and waits for that.
    pub fn stop(&self, timeout: Duration) {
        let (done, wait) = mpsc::channel();
        if self.tx.send(Request::Stop(done)).is_ok() {
            let _ = wait.recv_timeout(timeout);
        }
    }
}

fn run(
    services: Vec<Service>,
    rx: Receiver<Request>,
    shared: Arc<Mutex<Vec<Status>>>,
    on_change: impl Fn(&[Status]),
) {
    let mut slots: Vec<Slot> = services
        .iter()
        .map(|_| Slot {
            child: None,
            program: Default::default(),
            state: State::Stopped,
            failures: 0,
            retry_at: None,
            started_at: Instant::now(),
            healthy_since: None,
            unhealthy_since: None,
            after_ready_done: false,
        })
        .collect();
    let publish = |slots: &[Slot]| {
        let next: Vec<Status> = services
            .iter()
            .zip(slots)
            .map(|(s, slot)| Status {
                name: s.name.clone(),
                state: slot.state.clone(),
            })
            .collect();
        let mut current = shared.lock().unwrap();
        let changed = current.iter().zip(&next).any(|(a, b)| a.state != b.state);
        if changed {
            *current = next.clone();
            drop(current);
            on_change(&next);
        }
    };
    loop {
        for i in 0..services.len() {
            let blocked = slots[..i]
                .iter()
                .zip(&services)
                .find(|(slot, _)| slot.state != State::Healthy)
                .map(|(_, s)| s.name.clone());
            step(&services[i], &mut slots[i], blocked);
            publish(&slots);
        }
        match rx.recv_timeout(TICK) {
            Ok(Request::Restart) => {
                stop_all(&services, &mut slots);
                for slot in &mut slots {
                    slot.failures = 0;
                    slot.retry_at = None;
                }
                publish(&slots);
            }
            Ok(Request::Stop(done)) => {
                stop_all(&services, &mut slots);
                publish(&slots);
                let _ = done.send(());
                return;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                stop_all(&services, &mut slots);
                return;
            }
        }
    }
}

fn stop_all(services: &[Service], slots: &mut [Slot]) {
    for (service, slot) in services.iter().zip(slots.iter_mut()).rev() {
        if let Some(mut child) = slot.child.take() {
            (service.stop)(&mut child);
            let _ = child.kill();
            let _ = child.wait();
        }
        slot.state = State::Stopped;
        slot.after_ready_done = false;
        slot.healthy_since = None;
        slot.unhealthy_since = None;
    }
}

fn fail(slot: &mut Slot, reason: String) {
    slot.failures += 1;
    let wait = backoff(slot.failures);
    slot.retry_at = Some(Instant::now() + wait);
    slot.after_ready_done = false;
    slot.healthy_since = None;
    slot.unhealthy_since = None;
    slot.state = State::Failing(format!("{reason}; retrying in {}s", wait.as_secs().max(1)));
}

fn step(service: &Service, slot: &mut Slot, blocked_by: Option<String>) {
    let now = Instant::now();
    let Some(child) = slot.child.as_mut() else {
        if let Some(dependency) = blocked_by {
            slot.state = State::Waiting(format!("{} waits for {dependency}", service.name));
            return;
        }
        if slot.retry_at.is_some_and(|at| now < at) {
            return;
        }
        slot.state = State::Starting(format!("Starting {}", service.name));
        match (service.prepare)()
            .and_then(|()| (service.command)())
            .and_then(|mut command| {
                slot.program = command.get_program().into();
                crate::win::spawn_in_job(&mut command).map_err(|e| {
                    let why = crate::diagnose::spawn_reason(&e);
                    format!("{} could not be started: {why}", service.name)
                })
            }) {
            Ok(child) => {
                slot.child = Some(child);
                slot.started_at = now;
            }
            Err(reason) => fail(slot, reason),
        }
        return;
    };
    if let Ok(Some(exit)) = child.try_wait() {
        slot.child = None;
        let reason = crate::diagnose::exit_reason(exit.code(), &slot.program);
        fail(
            slot,
            format!("{} stopped unexpectedly: {reason}", service.name),
        );
        return;
    }
    let pid = child.id();
    let verdict = (service.ready)(pid).and_then(|()| {
        if slot.after_ready_done {
            return Ok(());
        }
        slot.state = State::Starting(format!("Preparing {}", service.name));
        (service.after_ready)().map(|()| slot.after_ready_done = true)
    });
    match verdict {
        Ok(()) => {
            slot.unhealthy_since = None;
            let since = *slot.healthy_since.get_or_insert(now);
            if now.duration_since(since) > STABLE_AFTER {
                slot.failures = 0;
            }
            slot.state = State::Healthy;
        }
        Err(reason) => {
            slot.healthy_since = None;
            let starting = slot.unhealthy_since.is_none()
                && !matches!(slot.state, State::Healthy | State::Failing(_));
            if starting && now.duration_since(slot.started_at) < service.start_timeout {
                slot.state = State::Starting(reason);
                return;
            }
            let since = *slot.unhealthy_since.get_or_insert(now);
            if now.duration_since(since) < HUNG_AFTER {
                slot.state = State::Failing(reason);
                return;
            }
            if let Some(mut child) = slot.child.take() {
                (service.stop)(&mut child);
                let _ = child.kill();
                let _ = child.wait();
            }
            fail(slot, format!("{reason} for too long, restarted"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_up_to_a_minute() {
        let waits: Vec<u64> = (1..=9).map(|n| backoff(n).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
    }

    #[test]
    fn summary_names_the_first_service_that_is_not_healthy() {
        let statuses = vec![
            Status {
                name: "PostgreSQL".into(),
                state: State::Healthy,
            },
            Status {
                name: "API".into(),
                state: State::Failing("API stopped".into()),
            },
        ];
        assert_eq!(summary(&statuses), "API stopped");
        assert!(!all_healthy(&statuses));
        assert!(all_healthy(&statuses[..1]));
    }

    fn sleeper(seconds: u32) -> Command {
        let mut c = crate::win::hidden("powershell.exe");
        c.args(["-NoProfile", "-Command", &format!("Start-Sleep {seconds}")]);
        c
    }

    #[test]
    #[ignore = "starts child processes; run with --ignored"]
    fn a_crashed_service_is_restarted() {
        let starts = Arc::new(Mutex::new(0));
        let counter = starts.clone();
        let service = Service {
            name: "sleeper".into(),
            prepare: Box::new(move || {
                *counter.lock().unwrap() += 1;
                Ok(())
            }),
            command: Box::new(|| Ok(sleeper(1))),
            ready: Box::new(|_| Ok(())),
            after_ready: Box::new(|| Ok(())),
            stop: Box::new(|_| {}),
            start_timeout: Duration::from_secs(5),
        };
        let supervisor = Supervisor::start(vec![service], |_| {});
        thread::sleep(Duration::from_secs(8));
        supervisor.stop(Duration::from_secs(5));
        assert!(*starts.lock().unwrap() >= 2, "restarted after exiting");
    }
}
