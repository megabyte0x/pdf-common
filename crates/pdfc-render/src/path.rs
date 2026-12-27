use pdfc_content::{invalid, numbers};
use pdfc_core::{Error, Object, Result};
use pdfc_raster::{FillRule, PathBuilder, Point, Transform};

#[derive(Default)]
pub(super) struct Current {
    pub path: PathBuilder,
    pub clip: Option<FillRule>,
    count: u32,
    pub rect: Option<[Point; 4]>,
}
impl Current {
    pub(super) fn materialize(&mut self) {
        if let Some([a, b, c, d]) = self.rect.take() {
            self.path
                .move_to(a.x, a.y)
                .line_to(b.x, b.y)
                .line_to(c.x, c.y)
                .line_to(d.x, d.y)
                .close();
        }
    }
    pub(super) fn add(&mut self, k: &[u8], a: &[Object<'_>], matrix: Transform) -> Result<()> {
        self.count += 1;
        if self.count > 8192 {
            return Err(Error::Limit("path operators"));
        }
        let point = |x, y| matrix.apply(Point::new(x, y));
        if self.count == 1 && k == b"re" && matrix.is_scale_translate() {
            let [x, y, w, h] = numbers(a)?;
            self.rect = Some([
                point(x, y),
                point(x + w, y),
                point(x + w, y + h),
                point(x, y + h),
            ]);
            return Ok(());
        }
        self.materialize();
        let p = &mut self.path;
        if p.current_point().is_none() && !matches!(k, b"m" | b"re") {
            return Err(invalid("missing current point"));
        }
        match k {
            b"m" | b"l" => {
                let [x, y] = numbers(a)?;
                let q = point(x, y);
                if k == b"m" {
                    p.move_to(q.x, q.y);
                } else {
                    p.line_to(q.x, q.y);
                }
            }
            b"re" => {
                let [x, y, w, h] = numbers(a)?;
                let q = point(x, y);
                p.move_to(q.x, q.y);
                for q in [point(x + w, y), point(x + w, y + h), point(x, y + h)] {
                    p.line_to(q.x, q.y);
                }
                p.close();
            }
            b"h" => {
                p.close();
            }
            _ => {
                let (a, b, c) = if k == b"c" {
                    let [x, y, u, v, w, z] = numbers(a)?;
                    (point(x, y), point(u, v), point(w, z))
                } else {
                    let [x, y, u, v] = numbers(a)?;
                    let end = point(u, v);
                    if k == b"v" {
                        (p.current_point().ok_or(invalid("curve"))?, point(x, y), end)
                    } else {
                        (point(x, y), end, end)
                    }
                };
                p.cubic_to(a.x, a.y, b.x, b.y, c.x, c.y);
            }
        }
        Ok(())
    }
}
