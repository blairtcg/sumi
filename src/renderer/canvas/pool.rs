use std::{
    num::NonZero,
    sync::{LazyLock, Mutex, PoisonError},
    thread,
};

const MAX_POOL_BUFFERS: usize = 16;
const MAX_POOLED_BUFFER_BYTES: usize = 16 * 1024 * 1024;

static POOL_CAP: LazyLock<usize> =
    LazyLock::new(|| thread::available_parallelism().map_or(4, NonZero::get).min(MAX_POOL_BUFFERS));
static DROP_POOL: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

#[derive(Clone, Copy, PartialEq, Eq)]
enum BufferState {
    Fresh,
    Reused,
}

pub(super) struct BufferGuard {
    buffer: Vec<u8>,
    state: BufferState,
}

impl BufferGuard {
    #[inline]
    pub(super) fn acquire(required_len: usize) -> Self {
        let mut buffer =
            DROP_POOL.lock().unwrap_or_else(PoisonError::into_inner).pop().unwrap_or_default();
        if buffer.len() == required_len {
            return Self { buffer, state: BufferState::Reused };
        }
        buffer.clear();
        buffer.resize(required_len, 0);
        Self { buffer, state: BufferState::Fresh }
    }

    #[inline]
    pub(super) fn needs_padding_clear(&self) -> bool {
        self.state == BufferState::Reused
    }

    #[inline]
    pub(super) fn as_slice(&self) -> &[u8] {
        &self.buffer
    }

    #[inline]
    pub(super) fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.buffer
    }
}

impl Drop for BufferGuard {
    #[inline]
    fn drop(&mut self) {
        let buf = std::mem::take(&mut self.buffer);
        let mut pool = DROP_POOL.lock().unwrap_or_else(PoisonError::into_inner);
        if pool.len() < *POOL_CAP && buf.capacity() <= MAX_POOLED_BUFFER_BYTES {
            pool.push(buf);
        }
    }
}
