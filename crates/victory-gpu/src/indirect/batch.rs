//! Clamps of many executions in one pass: the arguments of every indirect
//! execution between two points where they may change are bounded together,
//! at the first of them.
//!
//! The executions that come after it are not known yet when the pass is
//! recorded, so it reads what to clamp from a table of jobs in upload
//! memory, which the CPU goes on filling while the list is recorded: the
//! pass is as wide as the table and its threads past the count do nothing.
//! An execution that asks for a record already in the table (the title's
//! tile classes) reads the same clamped one.
//!
//! What the records charge the list's budget is as for records clamped
//! alone, times the executions that read them.

use windows::Win32::Graphics::Direct3D12::*;

use super::{Clamp, uav_barrier};
use crate::host::transition;

/// The jobs of one pass.
pub(crate) const JOBS: u32 = 256;
/// The bytes of its table in upload memory: the count, then the jobs.
pub(crate) const TABLE: u64 = 16 + 16 * JOBS as u64;
/// The bytes of a clamped record's place in the scratch buffer.
pub(crate) const SLOT: u32 = 32;
/// Extended batches hold a CPU binding prefix for each output record.
pub(crate) const EXTENDED_TABLE: u64 = TABLE + (JOBS * SLOT) as u64;
/// The source buffers a pass can read.
pub(crate) const SOURCES: usize = 4;
/// The most executions charged by one job: the most a record costs (2^26)
/// as often still fits 32 bits.
pub(crate) const TIMES: u32 = 31;

pub(crate) const SOURCE: &str = r#"
#define RS "SRV(t0), SRV(t1), SRV(t2), SRV(t3), SRV(t4), UAV(u0), UAV(u1)"
ByteAddressBuffer src0 : register(t0);
ByteAddressBuffer src1 : register(t1);
ByteAddressBuffer src2 : register(t2);
ByteAddressBuffer src3 : register(t3);
// The count and padding, then per job: source (bits 0-1), kind (4-7),
// words (8-11), executions (16-31), source offset, destination offset,
// and optional byte offset of the length-prefixed root argument data.
ByteAddressBuffer jobs : register(t4);
RWByteAddressBuffer dst_args : register(u0);
RWByteAddressBuffer budget : register(u1);
static const uint BUDGET = 1u << 27;
static const uint GROUPS = 1u << 20;
groupshared uint costs[64];
groupshared uint fits[64];
groupshared uint largest_asked;
groupshared uint all_asked;
uint load(uint source, uint at) {
    if (source == 0) return src0.Load(at);
    if (source == 1) return src1.Load(at);
    if (source == 2) return src2.Load(at);
    return src3.Load(at);
}
[RootSignature(RS)]
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID, uint gi : SV_GroupIndex) {
    uint count = jobs.Load(0);
    bool active = id.x < count;
    uint4 job = uint4(0, 0, 0, 0);
    uint record[5] = {0, 0, 0, 0, 0};
    uint cost = 0;
    uint asked = 0;
    uint kind = 0;
    uint words = 0;
    if (gi == 0) {
        largest_asked = 0;
        all_asked = 0;
    }
    // As the clamp of one execution (`super::SOURCE`) bounds them.
    if (active) {
        job = jobs.Load4(16 + id.x * 16);
        kind = (job.x >> 4) & 15;
        words = min((job.x >> 8) & 15, 5);
        for (uint w = 0; w < words; w++) {
            record[w] = load(job.x & 3, job.y + w * 4);
        }
        if (kind <= 1) {
            if (record[0] >= 1u << 23) {
                record[0] = 0;
                record[1] = 0;
            }
            record[1] = min(record[1], (1u << 26) / max(record[0], 1u));
            cost = record[0] * record[1];
        } else if (kind == 2) {
            uint3 g = uint3(record[0], record[1], record[2]);
            g = min(g, uint3(g.x <= WIDEST ? WIDEST : 65535u, 65535u, 65535u));
            if ((g.y != 0 && g.x > GROUPS / g.y) || (g.z != 0 && g.x * g.y > GROUPS / g.z)) {
                g = uint3(0, 0, 0);
            }
            cost = g.x * g.y * g.z * 64u;
            record[0] = g.x;
            record[1] = g.y;
            record[2] = g.z;
        } else {
            if (record[0] > 65535u) {
                record[0] = 0;
                record[1] = 0;
                record[2] = 0;
            }
            asked = record[0];
            record[1] = min(record[1], 1u);
            record[2] = min(record[2], 1u);
            cost = record[0] * record[1] * record[2] * 128u;
        }
        cost *= job.x >> 16;
    }
    costs[gi] = cost;
    GroupMemoryBarrierWithGroupSync();
    if (active && kind > 2) {
        uint was;
        InterlockedMax(largest_asked, asked, was);
        InterlockedAdd(all_asked, min(asked, 1u << 24), was);
    }
    uint first = id.x - gi;
    uint n = count > first ? min(64u, count - first) : 0u;
    if (gi == 0 && n > 0) {
        uint before;
        budget.InterlockedOr(0, 0, before);
        [allow_uav_condition]
        while (before < BUDGET) {
            uint next = before;
            for (uint j = 0; j < n; j++) {
                uint c = costs[j];
                if (c > 0 && next < BUDGET) {
                    next = (BUDGET - next < c) ? (REST ? BUDGET : next) : (next + c);
                }
            }
            if (next == before) break;
            uint prev;
            budget.InterlockedCompareExchange(0, before, next, prev);
            if (prev == before) break;
            before = prev;
        }
        uint at = before;
        uint refused = 0;
        uint biggest = 0;
        for (uint k = 0; k < n; k++) {
            uint c = costs[k];
            uint fit = 1;
            if (c > 0) {
                fit = (at < BUDGET && BUDGET - at >= c) ? 1u : 0u;
                at = (at >= BUDGET || BUDGET - at < c) ? (REST ? BUDGET : at) : (at + c);
                refused += 1 - fit;
                biggest = max(biggest, c);
            }
            fits[k] = fit;
        }
        // Diagnostics: the records that run empty for want of budget, and
        // the largest cost there was (small ones are not told).
        uint told;
        if (refused > 0) {
            budget.InterlockedAdd(12, refused, told);
        }
        if (biggest >= (1u << 22)) {
            budget.InterlockedMax(16, biggest, told);
        }
    }
    GroupMemoryBarrierWithGroupSync();
    if (gi == 0 && n > 0 && all_asked > 0) {
        uint was;
        budget.InterlockedMax(4, largest_asked, was);
        budget.InterlockedAdd(8, all_asked, was);
    }
    if (!active) {
        return;
    }
    if (fits[gi] == 0) {
        record[0] = 0;
        record[1] = 0;
        if (kind > 1) {
            record[2] = 0;
        }
    }
#ifdef EXTENDED_INDIRECT
    // Same clamp decision for every execution sharing this source job.
    uint binding = job.w;
    [loop]
    for (uint n = 0; binding != 0 && n < 31u; n++) {
        uint3 header = jobs.Load3(binding);
        uint dst = header.y;
        uint prefix_words = min(header.z, 64u);
        for (uint w = 0; w < prefix_words; w++) {
            dst_args.Store(dst + w * 4, jobs.Load(binding + 12 + w * 4));
        }
        for (uint w = 0; w < words; w++) {
            dst_args.Store(dst + (prefix_words + w) * 4, record[w]);
        }
        binding = header.x;
    }
    if (job.z == 0xffffffffu) return;
#endif
    for (uint w = 0; w < words; w++) {
        dst_args.Store(job.z + w * 4, record[w]);
    }
}
"#;

/// The words of a record of `kind` (PC argument numbering).
pub(crate) fn words(kind: u32) -> Option<u32> {
    super::min_stride(kind).map(|bytes| bytes / 4)
}

/// A job's first word.
pub(crate) fn job(source: u32, kind: u32, times: u32) -> u32 {
    source | (kind << 4) | (words(kind).unwrap_or(0) << 8) | (times << 16)
}

/// The jobs of a pass as the CPU fills them ([`SOURCE`]), and where it
/// keeps which record is where.
#[derive(Default)]
pub(crate) struct Table {
    /// The table in upload memory ([`TABLE`] bytes).
    at: usize,
    /// The place of the first clamped record in the scratch buffer.
    base: u32,
    /// The host copies it can read, by number ([`crate::shadow::Shadow::id`];
    /// 0: none).
    sources: [u64; SOURCES],
    /// How many executions each job is charged for so far.
    jobs: u32,
    used: u32,
    extended: bool,
    /// The job of a record (source, offset, kind).
    known: std::collections::HashMap<(u32, u32, u32), Job>,
}

/// Most recent job for one source record. Extended outputs share its
/// clamp and budget charge with ordinary executions of the same source.
#[derive(Clone, Copy)]
struct Job {
    index: u32,
    times: u32,
    plain: Option<u32>,
    binding: u32,
}

impl Table {
    /// A table at `at`, with no job yet.
    ///
    /// # Safety
    /// `at` is [`TABLE`] bytes of mapped upload memory, 4-byte aligned, that
    /// live until the list that reads them is recorded and is not run
    /// before.
    pub(crate) unsafe fn new(at: *mut u8, base: u32, sources: [u64; SOURCES]) -> Table {
        // SAFETY: the caller's.
        unsafe { at.cast::<u32>().write_volatile(0) };
        Table { at: at as usize, base, sources, ..Table::default() }
    }

    /// The mapped table also has its extended prefix storage.
    ///
    /// # Safety
    /// As for `new`, with `EXTENDED_TABLE` mapped bytes.
    pub(crate) unsafe fn new_extended(at: *mut u8, base: u32, sources: [u64; SOURCES]) -> Self {
        let mut table = unsafe { Self::new(at, base, sources) };
        table.extended = true;
        table
    }

    pub(crate) fn extended(&self) -> bool {
        self.extended
    }

    /// The place in the scratch buffer of the record of `kind` at `offset`
    /// of the host copy `id`, once the pass has run: a job of it is added if
    /// there is none. `None` if the pass cannot read that copy or has no
    /// room for another job.
    pub(crate) fn place(&mut self, id: u64, offset: u64, kind: u32) -> Option<u64> {
        self.place_record(id, offset, kind, &[], 1)
    }

    /// Each distinct root prefix has its own destination. Identical source
    /// records still share a clamp job and are charged together.
    pub(crate) fn place_extended(
        &mut self,
        id: u64,
        offset: u64,
        kind: u32,
        prefix: &[u32],
    ) -> Option<(u64, u32)> {
        if !self.extended || !(1..=64).contains(&prefix.len()) {
            return None;
        }
        let bytes = (prefix.len() as u32 + words(kind)?) * 4;
        let slots = bytes.div_ceil(SLOT);
        self.place_record(id, offset, kind, prefix, slots).map(|at| (at, slots * SLOT))
    }

    fn place_record(&mut self, id: u64, offset: u64, kind: u32, prefix: &[u32], slots: u32) -> Option<u64> {
        let source = self.sources.iter().position(|&s| s == id)? as u32;
        let offset = u32::try_from(offset).ok().filter(|o| o.is_multiple_of(4))?;
        offset.checked_add(words(kind)? * 4)?;
        let key = (source, offset, kind);
        let table = self.at as *mut u32;
        let mut existing = self.known.get_mut(&key).filter(|job| job.times < TIMES);
        if let Some(record) = existing.as_deref_mut()
            && prefix.is_empty()
            && let Some(at) = record.plain
        {
            record.times += 1;
            // SAFETY: a duplicate updates the existing job's count.
            unsafe { table.add(4 + 4 * record.index as usize).write_volatile(job(source, kind, record.times)) };
            return Some(u64::from(at));
        }
        let existing = existing.map(|record| *record);
        let mut record = existing.unwrap_or(Job { index: self.jobs, times: 0, plain: None, binding: 0 });
        let at = {
            if self.used + slots > JOBS || record.index >= JOBS {
                return None;
            }
            let relative = self.used * SLOT;
            let at = self.base + relative;
            self.used += slots;
            if prefix.is_empty() {
                record.plain = Some(at);
            } else {
                let entry = TABLE as u32 + relative;
                // SAFETY: extended output slots reserve room for three
                // execution words, the same size as this upload header.
                unsafe {
                    let to = table.add(entry as usize / 4);
                    to.write_volatile(record.binding);
                    to.add(1).write_volatile(at);
                    to.add(2).write_volatile(prefix.len() as u32);
                    for (i, &word) in prefix.iter().enumerate() {
                        to.add(3 + i).write_volatile(word);
                    }
                }
                record.binding = entry;
            }
            at
        };
        record.times += 1;
        if existing.is_none() {
            self.jobs += 1;
        }
        // SAFETY: each job owns exactly four words in the table, which the
        // GPU reads only after the command list is submitted.
        unsafe {
            let to = table.add(4 + 4 * record.index as usize);
            to.write_volatile(job(source, kind, record.times));
            to.add(1).write_volatile(offset);
            to.add(2).write_volatile(record.plain.unwrap_or(u32::MAX));
            to.add(3).write_volatile(record.binding);
            if existing.is_none() {
                table.write_volatile(self.jobs);
            }
        }
        self.known.insert(key, record);
        Some(u64::from(at))
    }
}

/// Records the pass over the table at `jobs` (a host address) into `dst`,
/// which is in state `before` and left in `INDIRECT_ARGUMENT`: after every
/// earlier shader write (the title's argument passes), before what reads
/// the clamped records.
pub(super) fn record(
    c: &Clamp,
    l: &ID3D12GraphicsCommandList,
    (dst, before): (&ID3D12Resource, D3D12_RESOURCE_STATES),
    budget: u64,
    sources: [u64; SOURCES],
    jobs: u64,
) {
    let after = transition(
        dst,
        D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT,
    );
    // SAFETY: an open list; our root signature and pipeline; live buffers:
    // the sources and the table are read in the common state (promoted).
    unsafe {
        l.ResourceBarrier(&[
            uav_barrier(),
            transition(dst, before, D3D12_RESOURCE_STATE_UNORDERED_ACCESS),
        ]);
        l.SetComputeRootSignature(&c.root);
        l.SetPipelineState(&c.pso);
        for (i, source) in sources.into_iter().enumerate() {
            l.SetComputeRootShaderResourceView(i as u32, source);
        }
        l.SetComputeRootShaderResourceView(SOURCES as u32, jobs);
        l.SetComputeRootUnorderedAccessView(SOURCES as u32 + 1, dst.GetGPUVirtualAddress());
        l.SetComputeRootUnorderedAccessView(SOURCES as u32 + 2, budget);
        l.Dispatch(JOBS.div_ceil(64), 1, 1);
        // Nothing else the pass writes is read before the next full wait
        // (the budget, by the next pass): only the records have to be there.
        l.ResourceBarrier(&[after]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An indexed draw's record is five words, one more than a draw's, and
    /// the extended layout rounds prefix plus record up to whole slots: the
    /// per-kind layout cache (`HostPipeline::indirect_root_layout`) and the
    /// stride a signature is made with must agree on it.
    #[test]
    fn indexed_records_are_one_word_longer_than_draws() {
        assert_eq!(words(0), Some(4));
        assert_eq!(words(1), Some(5));
        assert_eq!(words(2), Some(3));
        assert_eq!(words(10), Some(3));
        assert_eq!(words(3), None);
        for prefix in 1..=64u32 {
            let stride = |kind| ((prefix + words(kind).unwrap()) * 4).next_multiple_of(SLOT);
            assert!(stride(1) >= stride(0));
            assert_eq!(stride(1) % SLOT, 0);
            // The bytes `place_extended` reserves are the signature's stride.
            assert_eq!(stride(1), (prefix + 5).div_ceil(8) * SLOT);
        }
    }

    /// Jobs carry their kind and word count in one word.
    #[test]
    fn a_job_word_names_the_kind_and_its_words() {
        let j = job(2, 1, 3);
        assert_eq!((j & 3, (j >> 4) & 15, (j >> 8) & 15, j >> 16), (2, 1, 5, 3));
    }
}
