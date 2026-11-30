//! The state one command list's recording owns: what D3D12's `Reset` returns to its defaults.
//!
//! First step toward recording an Execute's lists on several threads (perf-10, design in the learnings
//! `perf-spikes.md` hand-off 10): a recording thread will own one `ListRec` per list, while the caches
//! and the cross-list state stay with the backend. Today it is one field of `VulkanBackend`, reset at
//! every `begin_list`, with the same semantics as the separate fields it replaces.
//!
//! Reference (rule 9): victory-gpu `State::reset` (draw.rs:960, `*self = State::default(); self.pipeline
//! = pipeline`) and D3D12's `ID3D12GraphicsCommandList::Reset`: no heaps, roots, buffers or targets,
//! the default viewports, topology, stencil reference and blend factor, and the list's initial pipeline.

use crate::fx::{FxNew, HashMap};
use crate::pipestate;
use frame::backend::{Stage, TargetRef};

/// The topology a list starts with: D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST (4). victory-gpu's default
/// state has the same.
pub const DEFAULT_TOPOLOGY: u32 = 4;

/// Root parameter slots kept in flat per-stage arrays (`0..64`); higher slots spill to a map.
pub const ROOT_SLOTS: usize = 64;
const INLINE_CONSTS: usize = 16;

/// Compact `Copy` list of vertex buffer slot indices (`0..16`) a graphics pipeline binds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VbSlots {
    slots: [u8; 16],
    len: u8,
}

impl VbSlots {
    pub fn from_iter(iter: impl IntoIterator<Item = u32>) -> Self {
        let mut out = Self::default();
        for s in iter {
            if (out.len as usize) < out.slots.len() && s < 16 {
                out.slots[out.len as usize] = s as u8;
                out.len += 1;
            }
        }
        out
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len as usize
    }

    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        self.slots[..self.len as usize].iter().map(|&s| u32::from(s))
    }

    #[inline]
    pub fn is_slot_zero_only(&self) -> bool {
        self.len == 1 && self.slots[0] == 0
    }
}

struct ConstSlot {
    len: u16,
    inline: [u32; INLINE_CONSTS],
    extra: Vec<u32>,
}

impl ConstSlot {
    const fn empty() -> Self {
        Self { len: 0, inline: [0; INLINE_CONSTS], extra: Vec::new() }
    }

    #[inline]
    fn set(&mut self, offset: u32, values: &[u32]) {
        let off = offset as usize;
        let end = off + values.len();
        let cur = self.len as usize;
        if cur <= INLINE_CONSTS && end <= INLINE_CONSTS {
            if off > cur {
                self.inline[cur..off].fill(0);
            }
            self.inline[off..end].copy_from_slice(values);
            if end > cur {
                self.len = end as u16;
            }
            return;
        }
        if cur <= INLINE_CONSTS {
            self.extra.clear();
            self.extra.extend_from_slice(&self.inline[..cur]);
        }
        if self.extra.len() < end {
            self.extra.resize(end, 0);
        }
        self.extra[off..end].copy_from_slice(values);
        self.len = self.extra.len().min(u16::MAX as usize) as u16;
    }

    #[inline]
    fn get(&self, dword: u32) -> u32 {
        let idx = dword as usize;
        let len = self.len as usize;
        if idx >= len {
            return 0;
        }
        if len <= INLINE_CONSTS {
            self.inline[idx]
        } else {
            self.extra.get(idx).copied().unwrap_or(0)
        }
    }

    fn as_slice(&self) -> &[u32] {
        let len = self.len as usize;
        if len <= INLINE_CONSTS { &self.inline[..len] } else { &self.extra[..len] }
    }

    #[inline]
    fn clear(&mut self) {
        self.len = 0;
    }
}

#[inline]
fn stage_idx(s: Stage) -> usize {
    match s {
        Stage::Graphics => 0,
        Stage::Compute => 1,
    }
}

#[inline]
fn stage_of(i: usize) -> Stage {
    if i == 0 { Stage::Graphics } else { Stage::Compute }
}

pub struct ListRec {
    /// The pipeline draws and dispatches use (the list's initial pipeline after a reset).
    pub cur_pipeline: u64,
    pub bound_heaps: Vec<u64>,
    /// Cached CBV/SRV/UAV heap start from `set_heaps` (`kind == 0`).
    pub cbv_heap_start: u64,
    root_consts: Box<[[ConstSlot; ROOT_SLOTS]; 2]>,
    root_consts_set: [u64; 2],
    root_consts_hi: HashMap<(Stage, u32), Vec<u32>>,
    root_tables: [[u64; ROOT_SLOTS]; 2],
    root_tables_set: [u64; 2],
    root_tables_hi: HashMap<(Stage, u32), u64>,
    root_views: [[u64; ROOT_SLOTS]; 2],
    root_views_set: [u64; 2],
    root_views_hi: HashMap<(Stage, u32), u64>,
    pub targets: Vec<TargetRef>,
    pub depth_target: Option<TargetRef>,
    pub viewports: Vec<frame::d3d::Viewport>,
    pub scissors: Vec<frame::d3d::Rect>,
    pub topology: u32,
    /// Stencil reference, blend constants, depth bounds, and the dynamic state set on the list's cb.
    pub list_state: pipestate::ListState,
    /// Live: vertex and index buffers as the title set them.
    pub vertex_views: [Option<frame::d3d::VertexView>; 16],
    pub index_view: Option<frame::d3d::IndexView>,
    /// The next dispatch is counted in threads (`DispatchX` flag 0x20): those threads.
    pub counted_threads: Option<[u32; 3]>,
}

impl ListRec {
    pub fn new() -> Self {
        Self {
            cur_pipeline: 0,
            bound_heaps: vec![],
            cbv_heap_start: 0,
            root_consts: Box::new(std::array::from_fn(|_| std::array::from_fn(|_| ConstSlot::empty()))),
            root_consts_set: [0; 2],
            root_consts_hi: HashMap::new(),
            root_tables: [[0; ROOT_SLOTS]; 2],
            root_tables_set: [0; 2],
            root_tables_hi: HashMap::new(),
            root_views: [[0; ROOT_SLOTS]; 2],
            root_views_set: [0; 2],
            root_views_hi: HashMap::new(),
            targets: vec![],
            depth_target: None,
            viewports: vec![],
            scissors: vec![],
            topology: DEFAULT_TOPOLOGY,
            list_state: Default::default(),
            vertex_views: [None; 16],
            index_view: None,
            counted_threads: None,
        }
    }

    #[inline]
    pub fn set_root_constants(&mut self, stage: Stage, slot: u32, offset: u32, values: &[u32]) {
        let s = stage_idx(stage);
        if (slot as usize) < ROOT_SLOTS {
            let i = slot as usize;
            let bit = 1u64 << i;
            if self.root_consts_set[s] & bit == 0 {
                self.root_consts_set[s] |= bit;
                self.root_consts[s][i].clear();
            }
            self.root_consts[s][i].set(offset, values);
        } else {
            let e = self.root_consts_hi.entry((stage, slot)).or_default();
            let end = offset as usize + values.len();
            if e.len() < end {
                e.resize(end, 0);
            }
            e[offset as usize..end].copy_from_slice(values);
        }
    }

    #[inline]
    pub fn root_const(&self, stage: Stage, slot: u32, dword: u32) -> u32 {
        let s = stage_idx(stage);
        if (slot as usize) < ROOT_SLOTS {
            let i = slot as usize;
            if self.root_consts_set[s] & (1u64 << i) == 0 {
                return 0;
            }
            self.root_consts[s][i].get(dword)
        } else {
            self.root_consts_hi.get(&(stage, slot)).and_then(|c| c.get(dword as usize)).copied().unwrap_or(0)
        }
    }

    #[inline]
    pub fn set_root_table(&mut self, stage: Stage, slot: u32, handle: u64) {
        let s = stage_idx(stage);
        if (slot as usize) < ROOT_SLOTS {
            let i = slot as usize;
            self.root_tables_set[s] |= 1u64 << i;
            self.root_tables[s][i] = handle;
        } else {
            self.root_tables_hi.insert((stage, slot), handle);
        }
    }

    #[inline]
    pub fn root_table(&self, stage: Stage, slot: u32) -> u64 {
        let s = stage_idx(stage);
        if (slot as usize) < ROOT_SLOTS {
            let i = slot as usize;
            if self.root_tables_set[s] & (1u64 << i) == 0 { 0 } else { self.root_tables[s][i] }
        } else {
            self.root_tables_hi.get(&(stage, slot)).copied().unwrap_or(0)
        }
    }

    #[inline]
    pub fn set_root_view(&mut self, stage: Stage, slot: u32, address: u64) {
        let s = stage_idx(stage);
        if (slot as usize) < ROOT_SLOTS {
            let i = slot as usize;
            self.root_views_set[s] |= 1u64 << i;
            self.root_views[s][i] = address;
        } else {
            self.root_views_hi.insert((stage, slot), address);
        }
    }

    /// Distinguishes an explicitly bound address `0` (`Some(0)`) from an unset slot (`None`).
    #[inline]
    pub fn root_view(&self, stage: Stage, slot: u32) -> Option<u64> {
        let s = stage_idx(stage);
        if (slot as usize) < ROOT_SLOTS {
            let i = slot as usize;
            (self.root_views_set[s] & (1u64 << i) != 0).then(|| self.root_views[s][i])
        } else {
            self.root_views_hi.get(&(stage, slot)).copied()
        }
    }

    pub fn all_root_views(&self) -> Vec<((Stage, u32), u64)> {
        let mut out = Vec::new();
        for s in 0..2 {
            let mut m = self.root_views_set[s];
            while m != 0 {
                let i = m.trailing_zeros() as usize;
                m &= m - 1;
                out.push(((stage_of(s), i as u32), self.root_views[s][i]));
            }
        }
        for (&k, &v) in &self.root_views_hi {
            out.push((k, v));
        }
        out
    }

    pub fn all_root_tables(&self) -> Vec<((Stage, u32), u64)> {
        let mut out = Vec::new();
        for s in 0..2 {
            let mut m = self.root_tables_set[s];
            while m != 0 {
                let i = m.trailing_zeros() as usize;
                m &= m - 1;
                out.push(((stage_of(s), i as u32), self.root_tables[s][i]));
            }
        }
        for (&k, &v) in &self.root_tables_hi {
            out.push((k, v));
        }
        out
    }

    pub fn all_root_consts(&self) -> Vec<((Stage, u32), Vec<u32>)> {
        let mut out = Vec::new();
        for s in 0..2 {
            let mut m = self.root_consts_set[s];
            while m != 0 {
                let i = m.trailing_zeros() as usize;
                m &= m - 1;
                out.push(((stage_of(s), i as u32), self.root_consts[s][i].as_slice().to_vec()));
            }
        }
        for (&k, v) in &self.root_consts_hi {
            out.push((k, v.clone()));
        }
        out
    }

    #[cfg(test)]
    pub fn has_no_roots(&self) -> bool {
        self.root_consts_set == [0; 2]
            && self.root_tables_set == [0; 2]
            && self.root_views_set == [0; 2]
            && self.root_consts_hi.is_empty()
            && self.root_tables_hi.is_empty()
            && self.root_views_hi.is_empty()
    }

    /// Back to the state a list starts with, keeping the allocations (~200 lists a present).
    pub fn reset(&mut self, pipeline: u64) {
        self.index_view = None;
        self.vertex_views = Default::default();
        self.bound_heaps.clear();
        self.cbv_heap_start = 0;
        for s in 0..2 {
            let mut m = self.root_consts_set[s];
            while m != 0 {
                let i = m.trailing_zeros() as usize;
                m &= m - 1;
                self.root_consts[s][i].clear();
            }
        }
        self.root_consts_set = [0; 2];
        self.root_tables_set = [0; 2];
        self.root_views_set = [0; 2];
        if !self.root_consts_hi.is_empty() {
            self.root_consts_hi.clear();
        }
        if !self.root_tables_hi.is_empty() {
            self.root_tables_hi.clear();
        }
        if !self.root_views_hi.is_empty() {
            self.root_views_hi.clear();
        }
        self.targets.clear();
        self.depth_target = None;
        self.viewports.clear();
        self.scissors.clear();
        self.topology = DEFAULT_TOPOLOGY;
        self.list_state = Default::default();
        self.counted_threads = None;
        self.cur_pipeline = pipeline;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reset list holds what a new one does, apart from its initial pipeline: nothing of the
    /// previous list leaks (an indexed draw before the list's own IASetIndexBuffer once used the
    /// previous list's buffer).
    #[test]
    fn reset_is_a_fresh_list() {
        let mut r = ListRec::new();
        r.cur_pipeline = 7;
        r.bound_heaps.push(1);
        r.cbv_heap_start = 0x5000;
        r.set_root_constants(Stage::Graphics, 0, 0, &[1, 2]);
        r.set_root_constants(Stage::Compute, 70, 1, &[9]);
        r.set_root_table(Stage::Compute, 1, 3);
        r.set_root_table(Stage::Graphics, 71, 8);
        r.set_root_view(Stage::Graphics, 2, 4);
        r.set_root_view(Stage::Compute, 72, 12);
        let t = TargetRef { handle: 1, resource: 5, desc: None, depth: false };
        r.targets.push(t);
        r.depth_target = Some(TargetRef { depth: true, ..t });
        r.viewports.push(frame::d3d::Viewport { x: 0.0, y: 0.0, w: 8.0, h: 8.0, min_depth: 0.0, max_depth: 1.0 });
        r.scissors.push(frame::d3d::Rect { left: 0, top: 0, right: 8, bottom: 8 });
        r.topology = 17;
        r.vertex_views[3] = Some(frame::d3d::VertexView { address: 0x1000, size: 64, stride: 16 });
        r.index_view = Some(frame::d3d::IndexView { address: 0x2000, size: 64, format: 57 });
        r.counted_threads = Some([1, 2, 3]);
        r.reset(9);
        let f = ListRec::new();
        assert_eq!(r.cur_pipeline, 9);
        assert_eq!(r.cbv_heap_start, 0);
        assert!(r.bound_heaps.is_empty() && r.has_no_roots());
        assert!(r.targets.is_empty() && r.depth_target.is_none() && r.viewports.is_empty() && r.scissors.is_empty());
        assert_eq!(r.topology, f.topology);
        assert!(r.vertex_views.iter().all(Option::is_none) && r.index_view.is_none() && r.counted_threads.is_none());
        assert_eq!(format!("{:?}", r.list_state), format!("{:?}", f.list_state));
    }

    #[test]
    fn root_arrays_handle_gaps_spills_zero_views_and_hi_slots() {
        let mut r = ListRec::new();
        assert_eq!(r.root_view(Stage::Graphics, 0), None);
        r.set_root_view(Stage::Graphics, 0, 0);
        assert_eq!(r.root_view(Stage::Graphics, 0), Some(0));
        r.set_root_view(Stage::Compute, 64, 0xdead);
        assert_eq!(r.root_view(Stage::Compute, 64), Some(0xdead));

        // Gap zeroing before offset, then spilling past INLINE_CONSTS (16).
        r.set_root_constants(Stage::Graphics, 1, 2, &[10, 20]);
        assert_eq!(r.root_const(Stage::Graphics, 1, 0), 0);
        assert_eq!(r.root_const(Stage::Graphics, 1, 2), 10);
        assert_eq!(r.root_const(Stage::Graphics, 1, 3), 20);
        r.set_root_constants(Stage::Graphics, 1, 15, &[77, 88]);
        assert_eq!(r.root_const(Stage::Graphics, 1, 2), 10);
        assert_eq!(r.root_const(Stage::Graphics, 1, 14), 0);
        assert_eq!(r.root_const(Stage::Graphics, 1, 15), 77);
        assert_eq!(r.root_const(Stage::Graphics, 1, 16), 88);

        // Overwriting low offsets after spilling past INLINE_CONSTS must update `extra`, not stale `inline`.
        r.set_root_constants(Stage::Graphics, 1, 2, &[111, 222]);
        assert_eq!(r.root_const(Stage::Graphics, 1, 2), 111);
        assert_eq!(r.root_const(Stage::Graphics, 1, 3), 222);
        assert_eq!(r.root_const(Stage::Graphics, 1, 16), 88);

        // Reset clears old const values even when the same slot is written later at an offset.
        r.reset(0);
        assert_eq!(r.root_view(Stage::Graphics, 0), None);
        r.set_root_constants(Stage::Graphics, 1, 5, &[99]);
        assert_eq!(r.root_const(Stage::Graphics, 1, 2), 0);
        assert_eq!(r.root_const(Stage::Graphics, 1, 5), 99);
    }

    #[test]
    fn vb_slots_compact_and_slot_zero() {
        let empty = VbSlots::from_iter([]);
        assert!(empty.is_empty() && !empty.is_slot_zero_only());
        let zero = VbSlots::from_iter([0]);
        assert!(zero.is_slot_zero_only() && zero.len() == 1);
        let multi = VbSlots::from_iter([0, 2, 5]);
        assert!(!multi.is_slot_zero_only());
        assert_eq!(multi.iter().collect::<Vec<_>>(), vec![0, 2, 5]);
    }
}
