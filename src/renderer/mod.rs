mod canvas;
mod cards;
mod encoder;
mod pixels;
mod print;

use std::{
    num::NonZero,
    path::Path,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use canvas::{create_drop_image, create_drop_image_from_webp};
pub use cards::CardLoader;
use encoder::CancelFlag;
use print::init_font;
use tokio::{
    sync::Semaphore,
    task,
    time::{Instant as TokioInstant, timeout_at},
    try_join,
};

use crate::{
    error::{Error, Result},
    metrics::Metrics,
};

const RENDER_TIMEOUT: Duration = Duration::from_secs(10);
const MIN_ENCODE_BUDGET: Duration = Duration::from_millis(150);
const QUEUE_MULTIPLIER: usize = 4;

struct CancelOnDrop(Option<CancelFlag>);

impl CancelOnDrop {
    const fn new(flag: CancelFlag) -> Self {
        Self(Some(flag))
    }

    fn disarm(mut self) {
        self.0 = None;
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(flag) = &self.0 {
            flag.cancel();
        }
    }
}

/*
=============
PrintNumber

The card print number between #1 and #999.
=============
*/
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PrintNumber(u16);

impl PrintNumber {
    pub const MIN: u16 = 1;
    pub const MAX: u16 = 999;

    #[must_use]
    #[inline]
    pub fn new(val: u32) -> Self {
        Self(val.clamp(u32::from(Self::MIN), u32::from(Self::MAX)) as u16)
    }

    #[must_use]
    #[inline]
    pub const fn value(self) -> u16 {
        self.0
    }
}

// fallback to 4 if os won't report core count
fn cpu_cores() -> usize {
    thread::available_parallelism().map_or(4, NonZero::get)
}

/*
=============
CardRenderer

Handles card image renders using dedicated CPU thread pool.
=============
*/
#[derive(Debug)]
pub struct CardRenderer {
    card_loader: CardLoader,
    pub start_time: Instant,
    pub stats: Metrics,
    cpu_semaphore: Arc<Semaphore>,
    queue_semaphore: Arc<Semaphore>,
    total_permits: usize,
    direct_decode: bool,
}

impl CardRenderer {
    pub fn new(cards_directory: impl AsRef<Path>) -> Result<Self> {
        let cores = cpu_cores();
        let queue_permits = cores.saturating_mul(QUEUE_MULTIPLIER).max(1);
        let direct_decode = std::env::var("DECODE_INTO").is_ok_and(|v| v == "1");
        tracing::info!(
            "sumi woke up with [{cores} cpu cores] (decode={})",
            if direct_decode { "direct" } else { "old" }
        );
        init_font();

        Ok(Self {
            card_loader: CardLoader::new(cards_directory)?,
            start_time: Instant::now(),
            stats: Metrics::default(),
            cpu_semaphore: Arc::new(Semaphore::new(cores)),
            queue_semaphore: Arc::new(Semaphore::new(queue_permits)),
            total_permits: cores,
            direct_decode,
        })
    }

    pub async fn wait_for_tasks_to_finish(&self) {
        let active_tasks =
            self.total_permits.saturating_sub(self.cpu_semaphore.available_permits());
        if active_tasks > 0 {
            tracing::info!("finishing {} active tasks..", active_tasks);
        }
        let _cpu_permits = self.cpu_semaphore.acquire_many(self.total_permits as u32).await;
        self.card_loader.wait_for_decodes().await;
        tracing::info!("all active tasks finished!");
    }

    #[allow(clippy::significant_drop_tightening)]
    pub async fn render_drop(
        &self,
        left_card_name: &str,
        right_card_name: &str,
        left_print_number: PrintNumber,
        right_print_number: PrintNumber,
    ) -> Result<Vec<u8>> {
        let _queue_permit =
            self.queue_semaphore.clone().try_acquire_owned().map_err(|_| Error::Overloaded)?;

        let deadline = TokioInstant::now() + RENDER_TIMEOUT;

        if self.direct_decode {
            let (left_file, right_file) = timeout_at(deadline, async {
                try_join!(
                    self.card_loader.read_file(left_card_name),
                    self.card_loader.read_file(right_card_name)
                )
            })
            .await
            .map_err(|_| Error::Timeout)??;

            let permit = timeout_at(deadline, self.cpu_semaphore.clone().acquire_owned())
                .await
                .map_err(|_| Error::Timeout)?
                .map_err(|_| Error::Internal("cpu semaphore died".to_string()))?;

            if deadline.saturating_duration_since(TokioInstant::now()) < MIN_ENCODE_BUDGET {
                return Err(Error::Timeout);
            }

            let cancel_flag = CancelFlag::new();
            let cancel_guard = CancelOnDrop::new(cancel_flag.clone());

            let result = timeout_at(
                deadline,
                task::spawn_blocking(move || {
                    let _permit = permit;
                    create_drop_image_from_webp(
                        &left_file.path,
                        &left_file.bytes,
                        &right_file.path,
                        &right_file.bytes,
                        left_print_number,
                        right_print_number,
                        cancel_flag,
                    )
                }),
            )
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|e| Error::Internal(format!("task failed: {e}")))?;

            cancel_guard.disarm();
            return result;
        }

        let (left_card, right_card) = timeout_at(deadline, async {
            try_join!(self.card_loader.get(left_card_name), self.card_loader.get(right_card_name))
        })
        .await
        .map_err(|_| Error::Timeout)??;

        let permit = timeout_at(deadline, self.cpu_semaphore.clone().acquire_owned())
            .await
            .map_err(|_| Error::Timeout)?
            .map_err(|_| Error::Internal("cpu semaphore died".to_string()))?;

        // skip spawning an encode that doesn't have enough budget left to finish
        if deadline.saturating_duration_since(TokioInstant::now()) < MIN_ENCODE_BUDGET {
            return Err(Error::Timeout);
        }

        let cancel_flag = CancelFlag::new();
        let cancel_guard = CancelOnDrop::new(cancel_flag.clone());

        let result = timeout_at(
            deadline,
            task::spawn_blocking(move || {
                let _permit = permit;
                create_drop_image(
                    &left_card,
                    &right_card,
                    left_print_number,
                    right_print_number,
                    cancel_flag,
                )
            }),
        )
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(|e| Error::Internal(format!("task failed: {e}")))?;

        cancel_guard.disarm();
        result
    }
}
