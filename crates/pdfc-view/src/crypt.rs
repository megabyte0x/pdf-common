//! The standard security handler, opened with the empty user password.
use crate::doc::Document;
use crate::obj::{Dict, Obj};
use pdfc_crypto::{aes::Aes, md5, rc4, sha2};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Method {
    Identity,
    Rc4,
    Aes128,
    Aes256,
}

/// Strings nested deeper than this inside one object stay encrypted.
const NESTING_DEPTH_MAX: u32 = 200;

#[derive(Debug)]
pub(crate) struct Crypt {
    key: Vec<u8>,
    strings: Method,
    streams: Method,
    encrypt_metadata: bool,
    locked: bool,
    skip: u32,
}

const PAD: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

fn text(o: &Obj) -> Vec<u8> {
    match o {
        Obj::Str(s) => s.to_vec(),
        _ => Vec::new(),
    }
}

impl Crypt {
    pub(crate) fn new(doc: &Document, d: &Dict, id: &[u8], skip: u32) -> Option<Self> {
        let v = doc.int(d, b"V").unwrap_or(0);
        let r = doc.int(d, b"R").unwrap_or(2);
        let o = text(&doc.get(d, b"O"));
        let u = text(&doc.get(d, b"U"));
        let p = doc.int(d, b"P").unwrap_or(0) as i32;
        let encrypt_metadata = !matches!(doc.get(d, b"EncryptMetadata"), Obj::Bool(false));
        let mut bits = doc.int(d, b"Length").unwrap_or(40);
        if bits < 40 {
            bits *= 8;
        }
        let mut len = (bits / 8).clamp(5, 32) as usize;
        if v == 1 {
            len = 5;
        }
        let (mut strings, mut streams) = (Method::Rc4, Method::Rc4);
        if v >= 4 {
            let filters = doc.get(d, b"CF");
            let method = |name: Obj| -> Method {
                let Some(n) = name.name() else {
                    return Method::Identity;
                };
                if n == b"Identity" {
                    return Method::Identity;
                }
                let Some(cf) = filters.dict().map(|f| doc.get(f, n)) else {
                    return Method::Identity;
                };
                match cf.dict().map(|c| doc.get(c, b"CFM")) {
                    Some(m) => match m.name() {
                        Some(b"V2") => Method::Rc4,
                        Some(b"AESV2") => Method::Aes128,
                        Some(b"AESV3") => Method::Aes256,
                        _ => Method::Identity,
                    },
                    None => Method::Identity,
                }
            };
            strings = method(doc.get(d, b"StrF"));
            streams = method(doc.get(d, b"StmF"));
            if v == 4 {
                len = 16;
            }
        }
        let (key, ok) = if r >= 5 {
            key_r5(doc, d, &u, r)
        } else {
            key_r4(&o, &u, p, id, r, len, encrypt_metadata)
        };
        Some(Self {
            key,
            strings,
            streams,
            encrypt_metadata,
            // Only attachments may be encrypted.
            locked: !ok && (strings != Method::Identity || streams != Method::Identity),
            skip,
        })
    }

    pub(crate) const fn locked(&self) -> bool {
        self.locked
    }
    pub(crate) const fn skips(&self, num: u32) -> bool {
        self.skip != 0 && num == self.skip
    }

    fn apply(&self, m: Method, data: &[u8], id: (u32, u16)) -> Vec<u8> {
        let object_key = |aes: bool| {
            let mut h = md5::Md5::new();
            h.update(&self.key);
            h.update(&id.0.to_le_bytes()[..3]);
            h.update(&id.1.to_le_bytes());
            if aes {
                h.update(b"sAlT");
            }
            let k = h.finalize();
            k[..(self.key.len() + 5).min(16)].to_vec()
        };
        match m {
            Method::Identity => data.to_vec(),
            Method::Rc4 => rc4::rc4(&object_key(false), data).unwrap_or_default(),
            Method::Aes128 => cbc(&object_key(true), data),
            Method::Aes256 => cbc(&self.key, data),
        }
    }

    pub(crate) fn stream(
        &self,
        doc: &Document,
        dict: &Dict,
        data: &[u8],
        id: (u32, u16),
    ) -> Option<Vec<u8>> {
        if id.0 == 0 || self.streams == Method::Identity || self.skips(id.0) {
            return None;
        }
        let kind = dict.raw(b"Type").and_then(Obj::name);
        if kind == Some(b"XRef") || (kind == Some(b"Metadata") && !self.encrypt_metadata) {
            return None;
        }
        // An explicit identity crypt filter leaves the stream alone.
        let filter = doc.get(dict, b"Filter");
        let first = match &filter {
            Obj::Arr(a) => a.first().map(|o| doc.resolve(o)),
            o => Some(o.clone()),
        };
        if first.as_ref().and_then(Obj::name) == Some(b"Crypt") {
            return None;
        }
        Some(self.apply(self.streams, data, id))
    }

    pub(crate) fn decrypt_strings(&self, o: &Obj, id: (u32, u16)) -> Obj {
        self.walk(o, id, 0)
    }

    fn walk(&self, o: &Obj, id: (u32, u16), depth: u32) -> Obj {
        if depth > NESTING_DEPTH_MAX || self.strings == Method::Identity {
            return o.clone();
        }
        match o {
            Obj::Str(s) => Obj::Str(Arc::from(self.apply(self.strings, s, id))),
            Obj::Arr(a) => Obj::Arr(Arc::new(
                a.iter().map(|v| self.walk(v, id, depth + 1)).collect(),
            )),
            Obj::Dict(d) => Obj::Dict(Arc::new(Dict::new(
                d.entries()
                    .iter()
                    .map(|(k, v)| (k.clone(), self.walk(v, id, depth + 1)))
                    .collect(),
            ))),
            _ => o.clone(),
        }
    }
}

// AES-CBC with the vector in front; damaged padding is left in place.
fn cbc(key: &[u8], data: &[u8]) -> Vec<u8> {
    let Some((iv, body)) = data.split_first_chunk::<16>() else {
        return Vec::new();
    };
    let body = &body[..body.len() / 16 * 16];
    let Ok(aes) = Aes::new(key) else {
        return Vec::new();
    };
    let mut out = vec![0; body.len()];
    aes.cbc_decrypt_no_padding_into(iv, body, &mut out).ok();
    if let Some(&n) = out.last()
        && (1..=16).contains(&n)
        && out.len() >= n as usize
    {
        out.truncate(out.len() - n as usize);
    }
    out
}

fn key_r4(
    o: &[u8],
    u: &[u8],
    p: i32,
    id: &[u8],
    r: i64,
    len: usize,
    metadata: bool,
) -> (Vec<u8>, bool) {
    let mut h = md5::Md5::new();
    h.update(&PAD);
    h.update(&o[..o.len().min(32)]);
    h.update(&p.to_le_bytes());
    h.update(id);
    if r >= 4 && !metadata {
        h.update(&[255; 4]);
    }
    let mut k = h.finalize();
    let len = len.min(16);
    if r >= 3 {
        for _ in 0..50 {
            k = md5::digest(&k[..len]);
        }
    }
    let key = k[..len].to_vec();
    let ok = if r == 2 {
        rc4::rc4(&key, &PAD).is_ok_and(|v| u.starts_with(&v))
    } else {
        let mut h = md5::Md5::new();
        h.update(&PAD);
        h.update(id);
        let mut v = rc4::rc4(&key, &h.finalize()).unwrap_or_default();
        for i in 1..=19u8 {
            let k: Vec<u8> = key.iter().map(|b| b ^ i).collect();
            v = rc4::rc4(&k, &v).unwrap_or_default();
        }
        u.len() >= 16 && v.len() >= 16 && u[..16] == v[..16]
    };
    (key, ok)
}

fn key_r5(doc: &Document, d: &Dict, u: &[u8], r: i64) -> (Vec<u8>, bool) {
    let ue = text(&doc.get(d, b"UE"));
    if u.len() < 48 || ue.len() < 32 {
        return (Vec::new(), false);
    }
    let hash = |salt: &[u8]| {
        if r == 5 {
            sha2::sha256(salt).to_vec()
        } else {
            hash_r6(b"", salt)
        }
    };
    let ok = hash(&u[32..40]) == u[..32];
    let k = hash(&u[40..48]);
    let mut key = vec![0; 32];
    if let Ok(aes) = Aes::new(&k) {
        aes.cbc_decrypt_no_padding_into(&[0; 16], &ue[..32], &mut key)
            .ok();
    }
    (key, ok)
}

// Algorithm 2.B of ISO 32000-2.
fn hash_r6(password: &[u8], salt: &[u8]) -> Vec<u8> {
    let mut first = password.to_vec();
    first.extend_from_slice(salt);
    let mut k = sha2::sha256(&first).to_vec();
    let mut round = 0;
    loop {
        let mut k1 = Vec::with_capacity(64 * (password.len() + k.len()));
        for _ in 0..64 {
            k1.extend_from_slice(password);
            k1.extend_from_slice(&k);
        }
        let mut iv = [0; 16];
        iv.copy_from_slice(&k[16..32]);
        let Ok(aes) = Aes::new(&k[..16]) else {
            return Vec::new();
        };
        let mut e = aes.cbc_encrypt_pkcs7(&iv, &k1);
        e.truncate(k1.len());
        let m = e[..16].iter().map(|&b| u32::from(b)).sum::<u32>() % 3;
        k = match m {
            0 => sha2::sha256(&e).to_vec(),
            1 => sha2::sha384(&e).to_vec(),
            _ => sha2::sha512(&e).to_vec(),
        };
        round += 1;
        if round >= 64 && u32::from(e[e.len() - 1]) + 32 <= round {
            break;
        }
    }
    k.truncate(32);
    k
}
