//! A writer can prepare one batch while its previous batch commits. The
//! writer keeps both device permits through the handoff and the final drain.
use std::{
    sync::mpsc::{self, Receiver, SyncSender},
    thread::Scope,
};

use super::{Batch, CancellationToken};
use crate::{budget::Reservation, job::CountGuard};

type Work<'a> = (Batch<'a>, Reservation, CountGuard<'a>);

pub(super) struct CommitQueue<'a> {
    submit: SyncSender<Work<'a>>,
    done: Receiver<()>,
    pending: bool,
    cancel: &'a CancellationToken,
}

impl<'a> CommitQueue<'a> {
    pub fn new<'env: 'a>(
        scope: &'a Scope<'a, 'env>,
        cancel: &'a CancellationToken,
        finish: impl Fn(Batch<'a>) + Send + 'a,
    ) -> Self {
        let (submit, jobs) = mpsc::sync_channel::<Work>(0);
        let (ack, done) = mpsc::sync_channel(1);
        scope.spawn(move || {
            for (batch, resources, working) in jobs {
                finish(batch);
                drop(resources);
                drop(working);
                if ack.send(()).is_err() {
                    break;
                }
            }
        });
        Self {
            submit,
            done,
            pending: false,
            cancel,
        }
    }

    pub fn wait(&mut self) {
        if self.pending {
            let _idle = self.cancel.idle();
            self.done.recv().expect("commit worker stopped");
            self.pending = false;
        }
    }

    pub fn start(&mut self, batch: Batch<'a>, resources: Reservation) {
        debug_assert!(!self.pending);
        self.submit
            .send((batch, resources, self.cancel.work()))
            .expect("commit worker stopped");
        self.pending = true;
    }
}
