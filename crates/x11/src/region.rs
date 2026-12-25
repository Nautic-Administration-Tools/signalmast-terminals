//! Areas made of rectangles, sorted in horizontal bands from top to bottom.

/// A rectangle that does not include its right and bottom edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Rect {
    pub x1: i32,
    pub y1: i32,
    pub x2: i32,
    pub y2: i32,
}
impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self {
            x1: x,
            y1: y,
            x2: x.saturating_add(w),
            y2: y.saturating_add(h),
        }
    }
    pub fn w(&self) -> i32 {
        self.x2 - self.x1
    }
    pub fn h(&self) -> i32 {
        self.y2 - self.y1
    }
    pub fn empty(&self) -> bool {
        self.x1 >= self.x2 || self.y1 >= self.y2
    }
    pub fn and(&self, o: &Rect) -> Rect {
        Rect {
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
            x2: self.x2.min(o.x2),
            y2: self.y2.min(o.y2),
        }
    }
    /// The smallest rectangle around both.
    pub fn around(&self, o: &Rect) -> Rect {
        if self.empty() {
            return *o;
        }
        if o.empty() {
            return *self;
        }
        Rect {
            x1: self.x1.min(o.x1),
            y1: self.y1.min(o.y1),
            x2: self.x2.max(o.x2),
            y2: self.y2.max(o.y2),
        }
    }
    pub fn shift(&self, dx: i32, dy: i32) -> Rect {
        Rect {
            x1: self.x1.saturating_add(dx),
            y1: self.y1.saturating_add(dy),
            x2: self.x2.saturating_add(dx),
            y2: self.y2.saturating_add(dy),
        }
    }
    pub fn has(&self, x: i32, y: i32) -> bool {
        x >= self.x1 && x < self.x2 && y >= self.y1 && y < self.y2
    }
    pub fn area(&self) -> i64 {
        if self.empty() {
            0
        } else {
            self.w() as i64 * self.h() as i64
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Region {
    r: Vec<Rect>,
    ext: Rect,
}
/// A region with more rectangles becomes its bounding box, so memory and time stay limited.
const MOST: usize = 200_000;

impl Region {
    pub fn rect(r: Rect) -> Self {
        if r.empty() {
            return Self::default();
        }
        Self { r: vec![r], ext: r }
    }
    pub fn rects(&self) -> &[Rect] {
        &self.r
    }
    pub fn bytes(&self) -> usize {
        self.r.len() * size_of::<Rect>()
    }
    pub fn bounds(&self) -> Rect {
        self.ext
    }
    pub fn empty(&self) -> bool {
        self.r.is_empty()
    }
    pub fn area(&self) -> i64 {
        self.r.iter().map(Rect::area).sum()
    }
    pub fn from_rects(list: &[Rect]) -> Self {
        // Joining halves keeps the work small for long lists.
        match list {
            [] => Self::default(),
            [r] => Self::rect(*r),
            _ => {
                let (a, b) = list.split_at(list.len() / 2);
                let (a, b) = (Self::from_rects(a), Self::from_rects(b));
                // Lists are often sorted already.
                if !a.empty() && !b.empty() && a.ext.y2 <= b.ext.y1 {
                    let mut r = a.r;
                    r.extend(b.r);
                    return Self::built(r);
                }
                a.or(&b)
            }
        }
    }
    fn built(r: Vec<Rect>) -> Self {
        let mut ext = Rect::default();
        for q in &r {
            ext = ext.around(q);
        }
        if r.len() > MOST {
            return Self::rect(ext);
        }
        Self { r, ext }
    }
    pub fn shifted(&self, dx: i32, dy: i32) -> Self {
        Self {
            r: self.r.iter().map(|r| r.shift(dx, dy)).collect(),
            ext: self.ext.shift(dx, dy),
        }
    }
    pub fn has(&self, x: i32, y: i32) -> bool {
        self.ext.has(x, y)
            && self.r[self.from(y)..]
                .iter()
                .take_while(|r| r.y1 <= y)
                .any(|r| r.has(x, y))
    }
    /// Index of the first rectangle that ends below `y`.
    fn from(&self, y: i32) -> usize {
        self.r.partition_point(|r| r.y2 <= y)
    }
    /// Call `f` with each part of `q` in this region.
    pub fn each(&self, q: &Rect, mut f: impl FnMut(Rect)) {
        if q.and(&self.ext).empty() {
            return;
        }
        for r in &self.r[self.from(q.y1)..] {
            if r.y1 >= q.y2 {
                break;
            }
            let p = r.and(q);
            if !p.empty() {
                f(p)
            }
        }
    }
    pub fn and(&self, o: &Region) -> Region {
        if self.ext.and(&o.ext).empty() {
            return Region::default();
        }
        if let [r] = self.r[..] {
            return o.and_rect(&r);
        }
        if let [r] = o.r[..] {
            return self.and_rect(&r);
        }
        self.op(o, |a, b| a && b)
    }
    pub fn and_rect(&self, q: &Rect) -> Region {
        if let [r] = self.r[..] {
            return Region::rect(r.and(q));
        }
        let mut out = vec![];
        self.each(q, |p| out.push(p));
        Self::built(out)
    }
    pub fn or(&self, o: &Region) -> Region {
        if self.empty() {
            return o.clone();
        }
        if o.empty() {
            return self.clone();
        }
        if let [r] = self.r[..] {
            if r.and(&o.ext) == o.ext {
                return self.clone();
            }
        }
        self.op(o, |a, b| a || b)
    }
    pub fn minus(&self, o: &Region) -> Region {
        if self.ext.and(&o.ext).empty() {
            return self.clone();
        }
        self.op(o, |a, b| a && !b)
    }
    #[cfg(test)]
    pub fn xor(&self, o: &Region) -> Region {
        self.op(o, |a, b| a != b)
    }
    fn op(&self, o: &Region, keep: fn(bool, bool) -> bool) -> Region {
        let (a, b) = (&self.r, &o.r);
        let mut ys: Vec<i32> = a.iter().chain(b).flat_map(|r| [r.y1, r.y2]).collect();
        ys.sort_unstable();
        ys.dedup();
        let mut out: Vec<Rect> = Vec::with_capacity(a.len() + b.len());
        let (mut i, mut j) = (0, 0);
        let mut last = 0..0;
        let mut xs: Vec<(i32, bool, bool)> = vec![];
        for y in ys.windows(2) {
            let (y1, y2) = (y[0], y[1]);
            while i < a.len() && a[i].y2 <= y1 {
                i += 1
            }
            while j < b.len() && b[j].y2 <= y1 {
                j += 1
            }
            xs.clear();
            for (list, at, first) in [(a, i, true), (b, j, false)] {
                for r in list[at..].iter().take_while(|r| r.y1 <= y1) {
                    xs.push((r.x1, first, true));
                    xs.push((r.x2, first, false));
                }
            }
            xs.sort_unstable();
            let start = out.len();
            let (mut na, mut nb, mut open) = (0, 0, None);
            let mut k = 0;
            while k < xs.len() {
                let x = xs[k].0;
                while k < xs.len() && xs[k].0 == x {
                    let n = if xs[k].2 { 1 } else { -1 };
                    if xs[k].1 {
                        na += n
                    } else {
                        nb += n
                    }
                    k += 1
                }
                match (open, keep(na > 0, nb > 0)) {
                    (None, true) => open = Some(x),
                    (Some(x1), false) => {
                        out.push(Rect { x1, y1, x2: x, y2 });
                        open = None
                    }
                    _ => {}
                }
            }
            // Join this band with the one above when both have the same columns.
            let same = !last.is_empty()
                && last.len() == out.len() - start
                && out[last.start].y2 == y1
                && last
                    .clone()
                    .zip(start..out.len())
                    .all(|(p, q)| out[p].x1 == out[q].x1 && out[p].x2 == out[q].x2);
            if same {
                out.truncate(start);
                out[last.clone()].iter_mut().for_each(|r| r.y2 = y2)
            } else {
                last = start..out.len()
            }
            if out.len() > MOST {
                return Self::rect(self.ext.around(&o.ext));
            }
        }
        Self::built(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn x11_region_operations_match_a_pixel_model() {
        const N: usize = 24;
        let mut seed = 7u32;
        let mut next = move |n: u32| {
            seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
            ((seed >> 16) % n) as i32
        };
        let bits = |r: &Region| {
            let mut m = [[false; N]; N];
            for q in r.rects() {
                for y in q.y1..q.y2 {
                    for x in q.x1..q.x2 {
                        assert!(!m[y as usize][x as usize], "overlap");
                        m[y as usize][x as usize] = true
                    }
                }
            }
            m
        };
        for _ in 0..300 {
            let mut make = || {
                let list: Vec<_> = (0..next(6))
                    .map(|_| Rect::new(next(16), next(16), next(8), next(8)))
                    .collect();
                (Region::from_rects(&list), list)
            };
            let ((a, la), (b, _)) = (make(), make());
            let (ma, mb) = (bits(&a), bits(&b));
            for (r, f) in [
                (a.and(&b), (|p, q| p && q) as fn(bool, bool) -> bool),
                (a.or(&b), |p, q| p || q),
                (a.minus(&b), |p, q| p && !q),
                (a.xor(&b), |p, q| p != q),
            ] {
                let m = bits(&r);
                for y in 0..N {
                    for x in 0..N {
                        assert_eq!(m[y][x], f(ma[y][x], mb[y][x]));
                        assert_eq!(m[y][x], r.has(x as i32, y as i32));
                    }
                }
            }
            for y in 0..N as i32 {
                for x in 0..N as i32 {
                    assert_eq!(a.has(x, y), la.iter().any(|r| r.has(x, y)));
                }
            }
        }
    }
}
