//! Builds outlines from the relative steps of Type 1 and Type 2 programs.
use crate::path::Path;

/// Points one glyph may have.
pub(super) const GLYPH_POINTS_MAX: usize = 1 << 18;

#[derive(Debug)]
pub(super) struct Pen {
    pub(super) path: Path,
    pub(super) at: [f64; 2],
    open: bool,
}

impl Pen {
    pub(super) const fn new() -> Self {
        Self {
            path: Path {
                verbs: Vec::new(),
                pts: Vec::new(),
            },
            at: [0.0; 2],
            open: false,
        }
    }
    /// Whether the glyph has as many points as it may.
    pub(super) fn is_full(&self) -> bool {
        self.path.pts.len() >= GLYPH_POINTS_MAX
    }
    pub(super) fn step(&mut self, dx: f64, dy: f64) {
        self.at[0] += dx;
        self.at[1] += dy;
    }
    pub(super) fn move_by(&mut self, dx: f64, dy: f64) {
        self.close();
        self.step(dx, dy);
    }
    fn start(&mut self) {
        if !self.open {
            self.path.move_to(self.at[0], self.at[1]);
            self.open = true;
        }
    }
    pub(super) fn line_by(&mut self, dx: f64, dy: f64) {
        self.start();
        self.step(dx, dy);
        self.path.line_to(self.at[0], self.at[1]);
    }
    /// Three steps: to the first control, to the second and to the end.
    pub(super) fn curve_by(&mut self, d: [f64; 6]) {
        self.start();
        self.step(d[0], d[1]);
        let a = self.at;
        self.step(d[2], d[3]);
        let b = self.at;
        self.step(d[4], d[5]);
        self.path.curve_to(a, b, self.at);
    }
    pub(super) fn close(&mut self) {
        if self.open {
            self.path.close();
            self.open = false;
        }
    }
}
