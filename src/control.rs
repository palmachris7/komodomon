//! Fan writes run on their own thread, with their own SMC connection.
//!
//! Freeing the fans from the thermal manager costs up to 9 s of sleeping on the
//! first rejection (`Ftst`, then retries). Doing that inside the key handler froze
//! the whole TUI, so the work is handed to this worker and the render loop only
//! sends a job and drains the replies. Same split as macfan's `control.rs`, minus
//! its state machine: the worker reports what the hardware read back, nothing else.
use std::sync::mpsc::{self, Receiver, Sender};

use crate::fan::{self, Fan, FanMode};
use crate::fans::{auto_report, target_report};
use crate::smc::Smc;

pub enum Job {
    Target { index: usize, fan: Fan, rpm: f32 },
    Auto { index: usize, fan: Fan },
    AllAuto { fans: Vec<Fan> },
    /// Drop the thermal-manager hold once nothing is manual any more.
    Release,
}

pub struct Reply {
    pub index: usize,
    /// Refreshed fan, so the panel shows reality as soon as the write lands.
    pub fan: Option<Fan>,
    pub msg: String,
}

pub struct FanControl {
    jobs: Sender<Job>,
    done: Receiver<Reply>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl FanControl {
    pub fn spawn() -> Self {
        let (jobs, job_rx) = mpsc::channel::<Job>();
        let (reply_tx, done) = mpsc::channel::<Reply>();
        let worker = std::thread::spawn(move || worker(job_rx, reply_tx));
        Self {
            jobs,
            done,
            worker: Some(worker),
        }
    }

    pub fn send(&self, job: Job) {
        // The worker only dies when the sender is gone, so a failed send means
        // there is nobody left to write; the next poll reports the stale state.
        let _ = self.jobs.send(job);
    }

    pub fn drain(&self) -> Vec<Reply> {
        self.done.try_iter().collect()
    }

    /// Block until the in-flight job finishes, then let the thread go.
    pub fn shutdown(mut self) {
        drop(self.jobs);
        if let Some(handle) = self.worker.take() {
            // Returns once the queue is empty and the in-flight job finished.
            let _ = handle.join();
        }
    }
}

fn worker(jobs: Receiver<Job>, done: Sender<Reply>) {
    let Ok(smc) = Smc::open() else {
        // No connection: say so instead of leaving the panel waiting forever.
        for job in jobs {
            let index = match job {
                Job::Target { index, .. } | Job::Auto { index, .. } => index,
                _ => 0,
            };
            let _ = done.send(Reply {
                index,
                fan: None,
                msg: "fan control: AppleSMC unavailable".into(),
            });
        }
        return;
    };

    while let Ok(job) = jobs.recv() {
        let (index, fan, msg) = match job {
            Job::Target { index, fan, rpm } => match fan::set_target(&smc, &fan, rpm) {
                Ok(applied) => {
                    let mut now = fan.clone();
                    fan::refresh(&smc, &mut now);
                    (index, Some(now.clone()), target_report(&fan, applied, &now))
                }
                Err(e) => (index, None, format!("fan write failed: {e}")),
            },
            Job::Auto { index, fan } => match fan::set_auto(&smc, &fan) {
                Ok(()) => {
                    let mut now = fan.clone();
                    fan::refresh(&smc, &mut now);
                    (index, Some(now.clone()), auto_report(&fan, &now))
                }
                Err(e) => (index, None, format!("fan write failed: {e}")),
            },
            Job::AllAuto { fans } => {
                let mut problems = Vec::new();
                for f in &fans {
                    if let Err(e) = fan::set_auto(&smc, f) {
                        problems.push(format!("{}: {e}", f.name));
                    }
                }
                let mut stuck = Vec::new();
                for f in &fans {
                    let mut now = f.clone();
                    fan::refresh(&smc, &mut now);
                    if now.mode != FanMode::Auto {
                        stuck.push(f.name.clone());
                    }
                }
                if problems.is_empty() && stuck.is_empty() {
                    let _ = fan::release_manager(&smc);
                }
                let msg = if !problems.is_empty() {
                    format!("fan write failed: {}", problems.join("; "))
                } else if !stuck.is_empty() {
                    format!("still not auto: {}", stuck.join(", "))
                } else {
                    format!("{} fans back to auto", fans.len())
                };
                (0, None, msg)
            }
            Job::Release => {
                let msg = match fan::release_manager(&smc) {
                    Ok(()) => "thermal manager released".to_string(),
                    Err(e) => format!("fan write failed: {e}"),
                };
                (0, None, msg)
            }
        };
        let _ = done.send(Reply { index, fan, msg });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// The UI must never wait on a write: a job is answered on the channel, even
    /// when the answer is a refusal.
    #[test]
    fn the_writer_answers_instead_of_making_the_ui_wait() {
        if Smc::open().is_err() {
            return;
        }
        let control = FanControl::spawn();
        control.send(Job::Release);
        let mut replies = Vec::new();
        for _ in 0..200 {
            replies.extend(control.drain());
            if !replies.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        control.shutdown();
        assert_eq!(replies.len(), 1);
        assert!(!replies[0].msg.is_empty());
    }
}
