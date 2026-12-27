use crate::{
    Bits, Error, Limit, block, buffer,
    header::{Quant, take},
    wavelet::{Midpoint, Sample},
};

#[derive(Clone, Copy)]
pub(super) struct Layout {
    w: usize,
    h: usize,
    levels: usize,
    bw: usize,
    bh: usize,
}

#[derive(Clone, Copy, Default)]
struct Band {
    w: usize,
    h: usize,
    kind: usize,
    quant: usize,
}

#[derive(Clone, Copy, Default)]
struct Descriptor {
    planes: usize,
    passes: usize,
    len: usize,
}

impl Layout {
    pub(super) fn new(w: usize, h: usize, levels: usize, bw: usize, bh: usize) -> Self {
        Self {
            w,
            h,
            levels,
            bw,
            bh,
        }
    }

    fn bands(self, r: usize) -> [Band; 3] {
        let mut bands = [Band::default(); 3];
        let stride = 1 << (self.levels - r);
        let w = self.w.div_ceil(stride);
        let h = self.h.div_ceil(stride);
        if r == 0 {
            bands[0] = Band {
                w,
                h,
                kind: 0,
                quant: 0,
            };
        } else {
            for (i, b) in bands.iter_mut().enumerate() {
                let kind = i + 1;
                *b = Band {
                    w: if kind == 2 { w.div_ceil(2) } else { w / 2 },
                    h: if kind == 1 { h.div_ceil(2) } else { h / 2 },
                    kind,
                    quant: 3 * (r - 1) + kind,
                };
            }
        }
        bands
    }

    fn capacity(self) -> (usize, usize, usize) {
        let mut cells = 0;
        let mut blocks = 0;
        let mut nodes = 0;
        for r in 0..=self.levels {
            let mut count = 0;
            for b in self.bands(r) {
                cells = cells.max(b.w.min(self.bw) * b.h.min(self.bh));
                let nx = b.w.div_ceil(self.bw);
                let ny = b.h.div_ceil(self.bh);
                count += nx * ny;
                nodes = nodes.max(Tree::new(nx, ny).len);
            }
            blocks = blocks.max(count);
        }
        (cells, if blocks <= 3 { 0 } else { blocks }, nodes)
    }

    pub(super) fn work_bytes(self, components: usize) -> Result<usize, Error> {
        let (cells, blocks, nodes) = self.capacity();
        if blocks > 262_144 {
            return Err(Limit);
        }
        Ok(self.w * self.h * components * 5
            + cells * size_of::<block::Cell>()
            + blocks * size_of::<Descriptor>()
            + nodes)
    }
}

// For one layer, each internal node is visited first for inclusion and
// immediately afterwards for zero planes if included. A single byte holds
// either exclusion, an unseen node, or the resolved minimum plus two.
struct Tree {
    offsets: [usize; 12],
    depth: usize,
    len: usize,
}
impl Tree {
    fn new(mut w: usize, mut h: usize) -> Self {
        let mut tree = Self {
            offsets: [0; 12],
            depth: 0,
            len: 0,
        };
        while w * h > 1 {
            w = w.div_ceil(2);
            h = h.div_ceil(2);
            tree.offsets[tree.depth] = tree.len;
            tree.depth += 1;
            tree.len += w * h;
        }
        tree
    }
    fn planes(
        &self,
        nodes: &mut [u8],
        bits: &mut Bits<'_, '_>,
        pos: (usize, usize),
        width: usize,
        max: usize,
    ) -> Result<usize, Error> {
        let mut path = [0; 12];
        for (i, p) in path[..self.depth].iter_mut().enumerate() {
            let shift = i + 1;
            *p = self.offsets[i] + (pos.1 >> shift) * width.div_ceil(1 << shift) + (pos.0 >> shift);
        }
        for &p in path[..self.depth].iter().rev() {
            if nodes[p] == 0 {
                nodes[p] = if bits.read(1)? == 0 { 255 } else { 1 };
            }
            if nodes[p] == 255 {
                return Ok(0);
            }
        }
        if bits.read(1)? == 0 {
            return Ok(0);
        }
        let mut zero = 0;
        for &p in path[..self.depth].iter().rev() {
            if nodes[p] == 1 {
                zero = bits.zeroes(zero, max)?;
                nodes[p] = zero as u8 + 2;
            } else {
                zero = usize::from(nodes[p] - 2);
            }
        }
        Ok(max - bits.zeroes(zero, max)?)
    }
}

pub(super) struct Scratch {
    cells: Vec<block::Cell>,
    masks: block::Masks,
    nodes: Vec<u8>,
    blocks: Vec<Descriptor>,
}
impl Scratch {
    pub(super) fn new(layout: Layout) -> Result<Self, Error> {
        let (cells, blocks, nodes) = layout.capacity();
        Ok(Self {
            cells: buffer(cells)?,
            masks: block::Masks::EMPTY,
            blocks: buffer(blocks)?,
            nodes: buffer(nodes)?,
        })
    }

    pub(super) fn packet<T: Sample>(
        &mut self,
        layout: Layout,
        r: usize,
        quant: &[Quant],
        packets: &mut &[u8],
        image: &mut [T],
    ) -> Result<(), Error> {
        let mut bits = Bits {
            s: packets,
            byte: 0,
            left: 0,
        };
        let bands = layout.bands(r);
        let mut small = [Descriptor::default(); 3];
        let blocks = if self.blocks.is_empty() {
            &mut small[..]
        } else {
            &mut self.blocks[..]
        };
        if bits.read(1)? == 0 {
            return bits.finish();
        }
        let mut descriptors = blocks.iter_mut();
        for b in bands {
            let nx = b.w.div_ceil(layout.bw);
            let ny = b.h.div_ceil(layout.bh);
            let tree = Tree::new(nx, ny);
            let nodes = &mut self.nodes[..tree.len];
            nodes.fill(0);
            for y in 0..ny {
                for x in 0..nx {
                    let planes =
                        tree.planes(nodes, &mut bits, (x, y), nx, quant[b.quant].planes)?;
                    let d = descriptors.next().ok_or(Limit)?;
                    *d = Descriptor::default();
                    if planes > 15 {
                        return Err(Error::Unsupported);
                    }
                    if planes != 0 {
                        let (passes, len) = bits.descriptor(planes)?;
                        *d = Descriptor {
                            planes,
                            passes,
                            len,
                        };
                    }
                }
            }
        }
        bits.finish()?;
        let mut descriptors = blocks.iter();
        let step = if r == 0 { 1 } else { 2 };
        for b in bands {
            for top in (0..b.h).step_by(layout.bh) {
                for left in (0..b.w).step_by(layout.bw) {
                    let d = descriptors.next().ok_or(Limit)?;
                    if d.planes == 0 {
                        continue;
                    }
                    let w = layout.bw.min(b.w - left);
                    let h = layout.bh.min(b.h - top);
                    let cells = &mut self.cells[..w * h];
                    block::decode(
                        cells,
                        &mut self.masks,
                        (w, h),
                        b.kind,
                        take(packets, d.len)?,
                        d.planes,
                        d.passes,
                    )?;
                    let origin = (top * step + b.kind / 2) * layout.w + left * step + b.kind % 2;
                    let midpoint = Midpoint::new(d.planes, d.passes);
                    let pitch = layout.w * step;
                    for (row, target) in
                        cells.chunks_exact(w).zip(image[origin..].chunks_mut(pitch))
                    {
                        if r == 0 {
                            scatter::<T, 1>(row, target, quant[b.quant].step, midpoint);
                        } else {
                            scatter::<T, 2>(row, target, quant[b.quant].step, midpoint);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

// Separate from the packet loop, whose many live values would otherwise
// spill in this one. Only the first of every `STEP` samples is replaced.
#[inline(never)]
fn scatter<T: Sample, const STEP: usize>(
    row: &[block::Cell],
    target: &mut [T],
    step: f32,
    midpoint: Midpoint,
) {
    debug_assert!((row.len() - 1) * STEP < target.len());
    let (groups, tail) = target.as_chunks_mut::<STEP>();
    for (group, cell) in groups.iter_mut().zip(row) {
        group[0] = T::coefficient(cell.value, step, midpoint);
    }
    // The last sample of an odd row has no partner.
    if let (Some(v), Some(cell)) = (tail.first_mut(), row.get(groups.len())) {
        *v = T::coefficient(cell.value, step, midpoint);
    }
}
