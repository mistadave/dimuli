//! Drives the sharp images of the suggestion preview: platform loads and the compose thread.

use std::time::Instant;

use super::{Controller, post};
use crate::large_preview::{LargeCommand, LargeResult, LargeStep, run_large};
use crate::platform::LargePixels;

impl Controller {
    /// Starts or stops what [`crate::state::AppState::plan_large`] asks for.
    pub(super) fn schedule_large(&self) {
        // The borrow ends with this statement; the platform calls below run without it.
        let commands = self.state.borrow_mut().plan_large();
        for command in commands {
            match command {
                LargeCommand::Load { token, ids, edge } => {
                    self.platform.load_large_images(token, &ids, edge);
                }
                LargeCommand::Cancel => self.platform.cancel_large_images(),
            }
        }
    }

    pub(super) fn large_image(&self, token: u64, id: u64, image: Option<LargePixels>) {
        // The borrow ends with this statement; the platform calls below run without it.
        let step = self.state.borrow_mut().large_image(token, id, image);
        let job = match step {
            LargeStep::Wait => return,
            LargeStep::Compose(job) => job,
            LargeStep::Abort => {
                // The platform would go on decoding the rest; the next suggestion follows.
                self.platform.cancel_large_images();
                self.schedule_large();
                return;
            }
        };
        let spawned = std::thread::Builder::new()
            .name("large-preview".into())
            .spawn(move || {
                let started = Instant::now();
                let result = run_large(job);
                log::info!(
                    "gallery: large preview composed in {} ms",
                    started.elapsed().as_millis()
                );
                post(move |controller| controller.finish_large(result));
            });
        if let Err(error) = spawned {
            log::error!("cannot start large preview thread: {error}");
            self.state.borrow_mut().large_spawn_failed();
        }
    }

    fn finish_large(&self, result: LargeResult) {
        self.update(|s| s.finish_large(result));
    }
}
