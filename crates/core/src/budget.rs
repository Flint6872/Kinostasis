#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryBudget {
    pub live_mailbox_capacity: usize,
    pub decoded_ring_frames: usize,
    pub thumbnail_lru_capacity: usize,
    pub thumbnail_cache_max_bytes: usize,
    pub max_background_encode_jobs: usize,
}

impl Default for MemoryBudget {
    fn default() -> Self {
        Self::baseline_8gb()
    }
}

impl MemoryBudget {
    pub const fn baseline_8gb() -> Self {
        Self {
            live_mailbox_capacity: 1,
            decoded_ring_frames: 3,
            thumbnail_lru_capacity: 128,
            thumbnail_cache_max_bytes: 32 * 1024 * 1024, // 32 MiB
            max_background_encode_jobs: 2,
        }
    }
}
