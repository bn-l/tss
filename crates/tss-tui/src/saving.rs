//! Settings changed in the interface, written to the config file on a
//! thread of their own (PLAN_responsive-interface.md, 3.9), so a slow or
//! hung disk never holds the interface up. Writes keep their order; one
//! that fails comes back to be said.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};

use tracing::warn;
use tss_config::{Setting, Value};

/// One write to the config file.
type Write = Box<dyn FnOnce() -> Result<(), tss_config::ConfigError> + Send>;

enum Job {
    Write(Write),
    /// Answered once every write before it is done.
    Flush(Sender<()>),
}

/// The thread writing settings to the config file.
#[derive(Debug)]
pub struct Saver {
    jobs: Sender<Job>,
    failed: Receiver<String>,
}

impl Saver {
    /// Starts the thread.
    ///
    /// # Errors
    ///
    /// If it can't start.
    pub fn start() -> std::io::Result<Saver> {
        let (jobs, take) = mpsc::channel::<Job>();
        let (fail, failed) = mpsc::channel();
        std::thread::Builder::new().name("tss-settings".into()).spawn(move || {
            for job in take {
                match job {
                    Job::Write(write) => {
                        if let Err(e) = write() {
                            warn!("{}", e.logged());
                            let _ = fail.send(e.to_string());
                        }
                    }
                    Job::Flush(done) => {
                        let _ = done.send(());
                    }
                }
            }
        })?;
        Ok(Saver { jobs, failed })
    }

    /// Sets `setting` to `value` in the config file at `path`, after every
    /// write asked for before. False if the thread is gone.
    pub fn save<T: Value>(&self, path: PathBuf, setting: &'static Setting<T>, value: T) -> bool {
        let write: Write = Box::new(move || tss_config::save(&path, setting, &value));
        self.jobs.send(Job::Write(write)).is_ok()
    }

    /// What failed to be written since last asked, each said in words.
    pub fn failures(&self) -> Vec<String> {
        self.failed.try_iter().collect()
    }

    /// Waits until every write asked for is done: before tss exits, and in
    /// tests.
    pub fn flush(&self) {
        let (done, wait) = mpsc::channel();
        if self.jobs.send(Job::Flush(done)).is_ok() {
            let _ = wait.recv();
        }
    }
}
