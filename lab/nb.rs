#![allow(dead_code)]
use std::time::Instant;
const fn is_space(b: u8) -> bool { SP[b as usize] }
static SP: [bool;256] = { let mut t=[false;256]; t[0]=true;t[9]=true;t[10]=true;t[12]=true;t[13]=true;t[32]=true; t };
const TENS: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];
pub(crate) fn plain_number(s: &[u8]) -> Option<(f64, usize)> {
    const EACH: u128 = u128::from_le_bytes([1; 16]);
    let neg = *s.first()? == b'-';
    let s = &s[usize::from(neg)..];
    let x = u128::from_le_bytes(*s.first_chunk::<16>()?);
    // The top bit of every byte that is no digit.
    let t = x ^ (EACH * 0x30);
    let mut other = (((t & (EACH * 0x7f)) + EACH * 0x76) | t) & (EACH * 0x80);
    if other == 0 {
        return None;
    }
    let whole = other.trailing_zeros() / 8;
    let (mut digits, mut end, mut scale) = (t, whole, 0);
    if (x >> (whole * 8)) as u8 == b'.' {
        other &= other - 1;
        if other == 0 {
            return None;
        }
        end = other.trailing_zeros() / 8;
        scale = end - whole - 1;
        // Close the gap the point leaves.
        let low = (1u128 << (whole * 8)) - 1;
        digits = (t & low) | ((t >> 8) & !low);
    }
    let n = whole + scale;
    if n == 0 || matches!((x >> (end * 8)) as u8, b'.' | b'-') {
        return None;
    }
    // The last digit goes to the last byte, and zeros before the first.
    let d = digits << (128 - n * 8);
    let eight = |v: u64| {
        let v = v.wrapping_mul(10).wrapping_add(v >> 8) & 0x00ff_00ff_00ff_00ff;
        let v = v.wrapping_mul(100).wrapping_add(v >> 16) & 0x0000_ffff_0000_ffff;
        v.wrapping_mul(10_000).wrapping_add(v >> 32) & 0xffff_ffff
    };
    let m = eight(d as u64) * 100_000_000 + eight((d >> 64) as u64);
    // Without branches, since how long numbers are is hard to foresee.
    let v = m as f64 / TENS[scale as usize & 15];
    let v = f64::from_bits(v.to_bits() | u64::from(neg) << 63);
    Some((v, end as usize + usize::from(neg)))
}
struct Marks {
    list: Vec<u32>,
    // Those before this one are done with.
    next: usize,
    // How far the bytes were looked through.
    seen: usize,
}

impl Marks {
    /// Bytes looked through at a time.
    const STEP_BYTES: usize = 4096;
    /// Marks that are enough for any path operator written with care.
    const ENOUGH: usize = 32;

    fn clear(&mut self, at: usize) {
        self.list.clear();
        self.next = 0;
        self.seen = at;
    }

    /// The next marks from `at`, enough of them unless `data` ends.
    #[inline]
    fn from(&mut self, data: &[u8], at: usize) -> &[u32] {
        // Marks are kept short: longer contents are read without them.
        if data.len() > u32::MAX as usize {
            return &[];
        }
        while self.list.get(self.next).is_some_and(|m| (*m as usize) < at) {
            self.next += 1;
        }
        if self.list.len() - self.next < Self::ENOUGH && self.seen < data.len() {
            self.look(data, at);
        }
        &self.list[self.next..]
    }

    #[inline(never)]
    fn look(&mut self, data: &[u8], at: usize) {
        self.list.drain(..self.next);
        self.next = 0;
        while self.list.len() < Self::ENOUGH && self.seen < data.len() {
            self.seen = self.seen.max(at);
            let part = &data[self.seen..data.len().min(self.seen + Self::STEP_BYTES)];
            let (blocks, rest) = part.as_chunks::<64>();
            for b in blocks {
                self.block(b, u64::MAX);
            }
            if !rest.is_empty() {
                let mut b = [0; 64];
                b[..rest.len()].copy_from_slice(rest);
                self.block(&b, (1 << rest.len()) - 1);
                self.seen -= 64 - rest.len();
            }
        }
    }

    // Lists the marks of one block, but for those outside of `within`.
    #[inline]
    fn block(&mut self, b: &[u8; 64], within: u64) {
        let marked = b.map(|b| u8::from(b.wrapping_sub(b'0') > 9));
        let mut bits = 0u64;
        for (k, eight) in marked.as_chunks::<8>().0.iter().enumerate() {
            // Every byte is 0 or 1: this gathers them in the top byte.
            let top = u64::from_le_bytes(*eight).wrapping_mul(0x0102_0408_1020_4080) >> 56;
            bits |= top << (8 * k);
        }
        bits &= within;
        let (from, count) = (self.list.len(), bits.count_ones() as usize);
        let at = self.seen as u32;
        // Eight at a time, of which the last ones may be too many.
        while bits != 0 {
            let eight: [u32; 8] = std::array::from_fn(|_| {
                let k = bits.trailing_zeros();
                bits &= bits.wrapping_sub(1);
                at.wrapping_add(k)
            });
            self.list.extend_from_slice(&eight);
        }
        self.list.truncate(from + count);
        self.seen += 64;
    }
}

/// Reads an ordinary number at `p`: its value, the same `number` finds,
/// where it ends, and how many of the marks it takes, of which the first is
/// the first from `p`. `None` leaves everything else to others.
#[inline]
fn marked_number(data: &[u8], p: usize, marks: &[u32]) -> Option<(f64, usize, usize)> {
    let mut used = 0;
    let mut p = p;
    let mut next = || {
        let m = marks.get(used).map(|m| *m as usize);
        used += 1;
        m
    };
    let mut end = next()?;
    let neg = data[p] == b'-';
    if neg {
        p += 1;
        end = next()?;
    }
    let mut m = digits(data, p, end)?;
    let mut len = end - p;
    let mut scale = 0;
    if data[end] == b'.' {
        let from = end + 1;
        end = next()?;
        scale = end - from;
        m = m * POWERS.get(scale)? + digits(data, from, end)?;
        len += scale;
    }
    if len == 0 || len > 15 || matches!(data[end], b'.' | b'-') {
        return None;
    }
    let v = m as f64 / POWERS[scale] as f64;
    // Without a branch, since signs are hard to foresee.
    let v = f64::from_bits(v.to_bits() | u64::from(neg) << 63);
    Some((v, end, used))
}

/// Powers of ten for up to eight digits.
const POWERS: [u64; 9] = [
    1,
    10,
    100,
    1000,
    10_000,
    100_000,
    1_000_000,
    10_000_000,
    100_000_000,
];

/// The value of the digits from `p` to `end`, eight at most, when enough
/// bytes come before.
#[inline]
fn digits(data: &[u8], p: usize, end: usize) -> Option<u64> {
    const ZEROS: u64 = 0x3030_3030_3030_3030;
    const KEPT: [u64; 9] = {
        let mut kept = [0; 9];
        let mut k = 1;
        while k < 9 {
            kept[k] = u64::MAX << (64 - 8 * k);
            k += 1;
        }
        kept
    };
    let eight = data[..end].last_chunk::<8>()?;
    let v = (u64::from_le_bytes(*eight) ^ ZEROS) & KEPT.get(end - p)?;
    // Pairs of digits, then of pairs, then of fours.
    let v = v.wrapping_mul(10).wrapping_add(v >> 8) & 0x00ff_00ff_00ff_00ff;
    let v = v.wrapping_mul(100).wrapping_add(v >> 16) & 0x0000_ffff_0000_ffff;
    Some(v.wrapping_mul(10_000).wrapping_add(v >> 32) & 0xffff_ffff)
}

#[inline(always)]
fn op_old(data:&[u8], at:usize, n:&mut [f64;6])->Option<(u8,usize,usize)>{
  let mut count=0; let mut p=at;
  loop { while data.get(p).is_some_and(|b| is_space(*b)) { p+=1; }
    let &b=data.get(p)?; if b>b'9' {return Some((b,count,p));}
    let (v,len)=plain_number(&data[p..])?; *n.get_mut(count)?=v; count+=1; p+=len; }
}
#[inline(always)]
fn op_new(data:&[u8], at:usize, n:&mut [f64;6], marks:&mut Marks)->Option<(u8,usize,usize)>{
  let marks=marks.from(data,at); let (mut count,mut p,mut k)=(0,at,0);
  loop { let end=*marks.get(k)? as usize; k+=1;
    if end==p { let b=data[p]; if is_space(b){p+=1;continue;} if b>b'9' {return Some((b,count,p));} }
    let (v,end,used)=marked_number(data,p,&marks[k-1..])?; *n.get_mut(count)?=v; count+=1; p=end; k=k+used-2; }
}
#[inline(always)]
fn conv(v:u64)->u64{ let v = v.wrapping_mul(10).wrapping_add(v >> 8) & 0x00ff_00ff_00ff_00ff;
    let v = v.wrapping_mul(100).wrapping_add(v >> 16) & 0x0000_ffff_0000_ffff;
    v.wrapping_mul(10_000).wrapping_add(v >> 32) & 0xffff_ffff }
#[inline(always)]
fn run8(s:&[u8])->Option<(u64,u32)>{ let x=u64::from_le_bytes(*s.first_chunk::<8>()?); const E:u64=0x0101_0101_0101_0101;
  let t=x^(E*0x30); let o=(((t&(E*0x7f))+E*0x76)|t)&(E*0x80); if o==0 {return None;} Some((t,o.trailing_zeros()/8)) }
#[inline(always)]
fn plain2(s:&[u8])->Option<(f64,usize)>{ let neg=*s.first()?==b'-'; let s=&s[usize::from(neg)..];
  let (t,w)=run8(s)?; let a=conv((t<<1)<<(63-8*w)); let mut end=w as usize; let (mut m,mut f)=(a,0usize);
  if s[end]==b'.' { let (t2,w2)=run8(&s[end+1..])?; f=w2 as usize; m=a*POWERS[f&7]+conv((t2<<1)<<(63-8*w2)); end+=1+f; }
  if w as usize+f==0 || matches!(s[end],b'.'|b'-') {return None;}
  let v=m as f64/TENS[f&7]; Some((f64::from_bits(v.to_bits()|u64::from(neg)<<63), end+usize::from(neg))) }
#[inline(always)]
fn op_v1(data:&[u8], at:usize, n:&mut [f64;6])->Option<(u8,usize,usize)>{
  let mut count=0; let mut p=at;
  loop { while data.get(p).is_some_and(|b| is_space(*b)) { p+=1; }
    let &b=data.get(p)?; if b>b'9' {return Some((b,count,p));}
    let (v,len)=plain2(&data[p..])?; *n.get_mut(count)?=v; count+=1; p+=len; }
}
#[inline(always)]
fn marked2(data: &[u8], p: usize, marks: &[u32]) -> Option<(f64, usize, usize)> {
    let neg = data[p] == b'-'; let mut used = usize::from(neg); let p = p + used;
    let mut end = *marks.get(used)? as usize; used += 1;
    let mut m = digits(data, p, end)?; let mut len = end - p; let mut scale = 0;
    if data[end] == b'.' { let from = end + 1; end = *marks.get(used)? as usize; used += 1; scale = end - from;
        m = m * POWERS.get(scale)? + digits(data, from, end)?; len += scale; }
    if len == 0 || len > 15 || matches!(data[end], b'.' | b'-') { return None; }
    let v = m as f64 / TENS[scale]; Some((f64::from_bits(v.to_bits() | u64::from(neg) << 63), end, used)) }
#[inline(always)]
fn op_v5(data:&[u8], at:usize, n:&mut [f64;6], marks:&mut Marks)->Option<(u8,usize,usize)>{
  let marks=marks.from(data,at); let (mut count,mut p,mut k)=(0,at,0);
  loop { let end=*marks.get(k)? as usize; k+=1;
    if end==p { let b=data[p]; if is_space(b){p+=1;continue;} if b>b'9' {return Some((b,count,p));} }
    let (v,end,used)=marked2(data,p,&marks[k-1..])?; *n.get_mut(count)?=v; count+=1; p=end; k=k+used-2; }
}
fn run(data:&[u8], new:u8)->(f64,usize,usize){
  let mut m=Marks{list:vec![],next:0,seen:0}; let (mut at,mut sum,mut ops,mut bad)=(16,0.0,0,0);
  while at<data.len()-64 { let mut n=[0.0;6];
    let r=match new {0=>op_old(data,at,&mut n),1=>op_v1(data,at,&mut n),2=>op_new(data,at,&mut n,&mut m),_=>op_v5(data,at,&mut n,&mut m)};
    match r { Some((b,c,p)) if is_space(data[p+1]) => { ops+=1; for v in &n[..c] {sum+=v;} sum+=b as f64; at=p+1; }
      _ => { bad+=1; at+=1; while !is_space(data[at]) {at+=1;} } } }
  (sum,ops,bad)
}
fn main(){ for f in std::env::args().skip(1) { let d=std::fs::read(&f).unwrap();
  for new in [0,1,2,3,0,1,2,3,0,1,2,3] { let t=Instant::now(); let r=run(&d,new); println!("{f} new={new} {:.1} ms {r:?}", t.elapsed().as_secs_f64()*1e3); } 
  let t=Instant::now(); let mut m=Marks{list:vec![],next:0,seen:0}; let mut at=16; let mut c=0; while m.seen<d.len() {let l=m.from(&d,at).len(); c+=l; at=m.seen;} println!("marks only {:.1} ms {c}", t.elapsed().as_secs_f64()*1e3);
} }
