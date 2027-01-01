//! The exported C ABI, called natively (the crate is also an `rlib`).
//!
//! The descriptors written by `pdf_merge_run` and `pdf_rotate_run` hold a
//! `u32` pointer, which is exact on `wasm32` but truncated on a 64-bit
//! host. To check the buffers natively anyway, this test binary installs a
//! tracking global allocator: while a thread "watches" a byte length, every
//! live allocation of exactly that length made on that thread is recorded,
//! so the output buffer handed to the caller can be found, compared with
//! the descriptor's low 32 bits, read, and freed through the matching
//! `*_dealloc` (whose layout is then checked).

#![cfg(feature = "pages")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ptr;

use pdfc_core::{Dictionary, Document, Object, Stream, StringFormat};
use pdfc_wasm::{
    STATUS_INVALID, STATUS_OK, STATUS_UNSUPPORTED, pdf_merge_alloc, pdf_merge_dealloc,
    pdf_merge_run, pdf_rotate_alloc, pdf_rotate_dealloc, pdf_rotate_run, size_analyzer_alloc,
    size_analyzer_dealloc, size_analyzer_run,
};

// ----- tracking allocator ------------------------------------------------------------

const SLOTS: usize = 32;

thread_local! {
    /// Byte length being watched on this thread (0: off).
    static WATCH: Cell<usize> = const { Cell::new(0) };
    /// Live watched allocations: (address, align).
    static LIVE: Cell<[(usize, usize); SLOTS]> = const { Cell::new([(0, 0); SLOTS]) };
    /// The last watched block freed: (address, size, align).
    static FREED: Cell<(usize, usize, usize)> = const { Cell::new((0, 0, 0)) };
}

struct Tracking;

fn note_alloc(address: usize, layout: Layout) {
    let _ = WATCH.try_with(|watch| {
        if watch.get() != 0 && watch.get() == layout.size() && address != 0 {
            let _ = LIVE.try_with(|live| {
                let mut slots = live.get();
                if let Some(slot) = slots.iter_mut().find(|slot| slot.0 == 0) {
                    *slot = (address, layout.align());
                }
                live.set(slots);
            });
        }
    });
}

fn note_free(address: usize, layout: Layout) {
    let _ = LIVE.try_with(|live| {
        let mut slots = live.get();
        if let Some(slot) = slots.iter_mut().find(|slot| slot.0 == address) {
            *slot = (0, 0);
            live.set(slots);
            let _ = FREED.try_with(|freed| freed.set((address, layout.size(), layout.align())));
        }
    });
}

#[allow(unsafe_code)]
// SAFETY: every method forwards to `System` with the caller's arguments
// unchanged; the bookkeeping only touches `Copy` thread-local cells and
// never allocates.
unsafe impl GlobalAlloc for Tracking {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded caller contract.
        let pointer = unsafe { System.alloc(layout) };
        note_alloc(pointer as usize, layout);
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded caller contract.
        let pointer = unsafe { System.alloc_zeroed(layout) };
        note_alloc(pointer as usize, layout);
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        note_free(pointer as usize, layout);
        // SAFETY: forwarded caller contract.
        unsafe { System.dealloc(pointer, layout) };
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: forwarded caller contract.
        let moved = unsafe { System.realloc(pointer, layout, new_size) };
        if !moved.is_null() {
            note_free(pointer as usize, layout);
            // SAFETY: `layout.align()` is valid and `new_size` is accepted by
            // `realloc`'s contract, so this layout is valid too.
            note_alloc(moved as usize, unsafe {
                Layout::from_size_align_unchecked(new_size, layout.align())
            });
        }
        moved
    }
}

#[global_allocator]
static GLOBAL: Tracking = Tracking;

/// Runs `call` while watching allocations of `length` bytes and returns
/// the watched blocks still live afterwards.
fn watching(length: usize, call: impl FnOnce() -> i32) -> (i32, Vec<(usize, usize)>) {
    LIVE.with(|live| live.set([(0, 0); SLOTS]));
    WATCH.with(|watch| watch.set(length));
    let status = call();
    WATCH.with(|watch| watch.set(0));
    let live = LIVE
        .with(Cell::get)
        .into_iter()
        .filter(|slot| slot.0 != 0)
        .collect();
    LIVE.with(|live| live.set([(0, 0); SLOTS]));
    (status, live)
}

/// Frees `address` through `free` and checks that the allocator saw it
/// released with exactly `length` bytes and `align`.
#[allow(unsafe_code)]
fn release_and_check(
    free: unsafe extern "C" fn(*mut u8, usize),
    address: usize,
    length: usize,
    align: usize,
) {
    LIVE.with(|slots| {
        let mut value = [(0, 0); SLOTS];
        value[0] = (address, align);
        slots.set(value);
    });
    FREED.with(|freed| freed.set((0, 0, 0)));
    // SAFETY: callers pass a live block from the matching allocator (or an
    // output buffer) together with its length.
    unsafe { free(address as *mut u8, length) };
    LIVE.with(|slots| slots.set([(0, 0); SLOTS]));
    assert_eq!(FREED.with(Cell::get), (address, length, align));
}

// ----- fixtures ------------------------------------------------------------------------

fn pdf(tag: &str, pages: usize, encrypted: bool) -> Vec<u8> {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let mut kids = Vec::new();
    for number in 1..=pages {
        let content = doc.add_object(Stream::new(
            Dictionary::new(),
            format!("BT ({tag} {number}) Tj ET").into_bytes(),
        ));
        kids.push(Object::Reference(doc.add_object(Dictionary::from_iter([
            ("Type", Object::name("Page")),
            ("Parent", Object::Reference(pages_id)),
            ("Contents", Object::Reference(content)),
        ]))));
    }
    let image = doc.add_object(Stream::new(
        Dictionary::from_iter([("Subtype", Object::name("Image"))]),
        vec![7; 30],
    ));
    doc.objects.insert(
        pages_id,
        Object::Dictionary(Dictionary::from_iter([
            ("Type", Object::name("Pages")),
            ("Kids", Object::Array(kids)),
            ("Count", Object::from(pages)),
            (
                "MediaBox",
                Object::Array(vec![0.into(), 0.into(), 612.into(), 792.into()]),
            ),
            (
                "Resources",
                Object::Dictionary(Dictionary::from_iter([(
                    "XObject",
                    Object::Dictionary(Dictionary::from_iter([("Im0", Object::Reference(image))])),
                )])),
            ),
        ])),
    );
    let catalog = doc.add_object(Dictionary::from_iter([
        ("Type", Object::name("Catalog")),
        ("Pages", Object::Reference(pages_id)),
    ]));
    doc.trailer.set("Root", catalog);
    if encrypted {
        // A standard security handler whose password nobody supplies: the
        // document stays encrypted.
        let string = |byte: u8| Object::String(vec![byte; 32], StringFormat::Hexadecimal);
        doc.trailer.set(
            "Encrypt",
            Object::Dictionary(Dictionary::from_iter([
                ("Filter", Object::name("Standard")),
                ("V", Object::Integer(1)),
                ("R", Object::Integer(2)),
                ("O", string(0x11)),
                ("U", string(0x22)),
                ("P", Object::Integer(-4)),
            ])),
        );
        doc.trailer.set("ID", Object::Array(vec![string(0x33)]));
    }
    doc.save()
}

fn pack(inputs: &[&[u8]]) -> Vec<u8> {
    let mut out = (inputs.len() as u32).to_le_bytes().to_vec();
    for input in inputs {
        out.extend_from_slice(&(input.len() as u32).to_le_bytes());
        out.extend_from_slice(input);
    }
    out
}

/// A caller-side buffer from one of the module's allocators.
struct Buffer {
    pointer: *mut u8,
    length: usize,
    free: unsafe extern "C" fn(*mut u8, usize),
}

impl Buffer {
    fn new(
        alloc: extern "C" fn(usize) -> *mut u8,
        free: unsafe extern "C" fn(*mut u8, usize),
        bytes: &[u8],
    ) -> Self {
        let pointer = alloc(bytes.len());
        assert!(!pointer.is_null());
        #[allow(unsafe_code)]
        // SAFETY: the allocator returned a block of `bytes.len()` writable
        // bytes (or a dangling pointer for zero bytes, where nothing is copied).
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), pointer, bytes.len());
        }
        Self {
            pointer,
            length: bytes.len(),
            free,
        }
    }

    fn bytes(&self) -> Vec<u8> {
        #[allow(unsafe_code)]
        // SAFETY: the block holds `length` initialised bytes while `self` lives.
        unsafe {
            if self.length == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(self.pointer, self.length).to_vec()
            }
        }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        #[allow(unsafe_code)]
        // SAFETY: the block came from the matching allocator with this length.
        unsafe {
            (self.free)(self.pointer, self.length);
        }
    }
}

fn size_buffer(bytes: &[u8]) -> Buffer {
    Buffer::new(size_analyzer_alloc, size_analyzer_dealloc, bytes)
}

fn merge_buffer(bytes: &[u8]) -> Buffer {
    Buffer::new(pdf_merge_alloc, pdf_merge_dealloc, bytes)
}

fn rotate_buffer(bytes: &[u8]) -> Buffer {
    Buffer::new(pdf_rotate_alloc, pdf_rotate_dealloc, bytes)
}

const SENTINEL: u8 = 0xA5;

// ----- size analyzer -------------------------------------------------------------------

#[allow(unsafe_code)]
fn run_size(input: &[u8]) -> (i32, [u8; 48]) {
    let input = size_buffer(input);
    let result = size_buffer(&[SENTINEL; 48]);
    // SAFETY: both buffers are live, sized as the call requires.
    let status = unsafe { size_analyzer_run(input.pointer, input.length, result.pointer) };
    (status, result.bytes().try_into().unwrap())
}

#[test]
fn size_run_writes_six_little_endian_u64() {
    let input = pdf("size", 3, false);
    let (status, record) = run_size(&input);
    assert_eq!(status, STATUS_OK);
    let values: Vec<u64> = record
        .as_chunks::<8>()
        .0
        .iter()
        .map(|chunk| u64::from_le_bytes(*chunk))
        .collect();
    let expected = pdfc_ops::analyze_pdf(&input).unwrap();
    assert_eq!(
        values,
        [
            expected.pages,
            expected.images,
            expected.fonts,
            expected.page_content,
            expected.metadata,
            expected.other_streams,
        ]
    );
    assert_eq!(values[0], 3);
    assert_eq!(values[1], 30);
    assert_eq!(values[3], ("BT (size 1) Tj ET".len() * 3) as u64);
}

#[test]
fn size_run_statuses() {
    let (status, record) = run_size(b"definitely not a PDF");
    assert_eq!(status, STATUS_INVALID);
    assert_eq!(record, [SENTINEL; 48], "result untouched on failure");

    let (status, record) = run_size(&pdf("enc", 1, true));
    assert_eq!(status, STATUS_UNSUPPORTED);
    assert_eq!(record, [SENTINEL; 48]);

    // Zero-length input (a dangling, non-null pointer) is simply not a PDF.
    let (status, _) = run_size(b"");
    assert_eq!(status, STATUS_INVALID);
}

#[test]
#[allow(unsafe_code)]
fn size_run_rejects_null_pointers() {
    let input = size_buffer(&pdf("null", 1, false));
    let result = size_buffer(&[SENTINEL; 48]);
    // SAFETY: null pointers are rejected before any access; the other
    // arguments are valid buffers.
    unsafe {
        assert_eq!(
            size_analyzer_run(ptr::null(), input.length, result.pointer),
            STATUS_INVALID
        );
        assert_eq!(
            size_analyzer_run(input.pointer, input.length, ptr::null_mut()),
            STATUS_INVALID
        );
        assert_eq!(
            size_analyzer_run(ptr::null(), 0, ptr::null_mut()),
            STATUS_INVALID
        );
    }
    assert_eq!(result.bytes(), [SENTINEL; 48]);
}

// ----- merge ---------------------------------------------------------------------------

/// Calls `pdf_merge_run`; on success, checks the descriptor against the
/// buffer actually handed over, frees it with `pdf_merge_dealloc` and
/// returns its bytes.
#[allow(unsafe_code)]
fn run_merge(packed: &[u8], expected_length: usize) -> (i32, [u8; 8], Option<Vec<u8>>) {
    let input = merge_buffer(packed);
    let result = merge_buffer(&[SENTINEL; 8]);
    let (status, live) = watching(expected_length, || {
        // SAFETY: both buffers are live, sized as the call requires.
        unsafe { pdf_merge_run(input.pointer, input.length, result.pointer) }
    });
    let descriptor: [u8; 8] = result.bytes().try_into().unwrap();
    if status != STATUS_OK {
        assert!(live.is_empty(), "no buffer may leak on failure");
        return (status, descriptor, None);
    }
    let pointer = u32::from_le_bytes(descriptor[..4].try_into().unwrap());
    let length = u32::from_le_bytes(descriptor[4..].try_into().unwrap()) as usize;
    assert_eq!(length, expected_length);
    assert_eq!(live.len(), 1, "exactly the output buffer is handed over");
    let (address, align) = live[0];
    assert_eq!(
        address as u32, pointer,
        "descriptor holds the buffer address"
    );
    assert_eq!(align, 1);
    // SAFETY: `address` is the live output block of `length` bytes.
    let output = unsafe { std::slice::from_raw_parts(address as *const u8, length).to_vec() };
    release_and_check(pdf_merge_dealloc, address, length, 1);
    (status, descriptor, Some(output))
}

#[test]
fn merge_run_hands_over_the_merged_pdf() {
    let a = pdf("A", 2, false);
    let b = pdf("B", 1, false);
    let expected = pdfc_ops::merge_pdfs(&[&a, &b]).unwrap();
    let (status, _, output) = run_merge(&pack(&[&a, &b]), expected.len());
    assert_eq!(status, STATUS_OK);
    let output = output.unwrap();
    assert_eq!(output, expected);
    assert_eq!(Document::load(&output).unwrap().page_ids().len(), 3);
}

#[test]
fn merge_run_statuses() {
    let good = pdf("ok", 1, false);
    let locked = pdf("enc", 1, true);
    let invalid_payloads = [
        Vec::new(),
        vec![1, 0],
        pack(&[]),
        pack(&[b"garbage"]),
        pack(&[&good, b""]),
        [pack(&[&good]), vec![0]].concat(),
        pack(&[&good])[..20].to_vec(),
    ];
    for payload in &invalid_payloads {
        let (status, descriptor, _) = run_merge(payload, 1);
        assert_eq!(status, STATUS_INVALID, "{payload:?}");
        assert_eq!(descriptor, [SENTINEL; 8]);
    }
    for payload in [pack(&[&locked]), pack(&[&good, &locked])] {
        let (status, descriptor, _) = run_merge(&payload, 1);
        assert_eq!(status, STATUS_UNSUPPORTED);
        assert_eq!(descriptor, [SENTINEL; 8]);
    }
}

#[test]
#[allow(unsafe_code)]
fn merge_run_rejects_null_pointers() {
    let input = merge_buffer(&pack(&[&pdf("n", 1, false)]));
    let result = merge_buffer(&[SENTINEL; 8]);
    // SAFETY: null pointers are rejected before any access.
    unsafe {
        assert_eq!(
            pdf_merge_run(ptr::null(), input.length, result.pointer),
            STATUS_INVALID
        );
        assert_eq!(
            pdf_merge_run(input.pointer, input.length, ptr::null_mut()),
            STATUS_INVALID
        );
    }
    assert_eq!(result.bytes(), [SENTINEL; 8]);
}

// ----- rotate --------------------------------------------------------------------------

#[allow(unsafe_code)]
fn run_rotate(
    input: &[u8],
    degrees: i32,
    expected_length: usize,
) -> (i32, [u8; 8], Option<Vec<u8>>) {
    let input = rotate_buffer(input);
    let result = rotate_buffer(&[SENTINEL; 8]);
    let (status, live) = watching(expected_length, || {
        // SAFETY: both buffers are live, sized as the call requires.
        unsafe { pdf_rotate_run(input.pointer, input.length, degrees, result.pointer) }
    });
    let descriptor: [u8; 8] = result.bytes().try_into().unwrap();
    if status != STATUS_OK {
        assert!(live.is_empty(), "no buffer may leak on failure");
        return (status, descriptor, None);
    }
    let pointer = u32::from_le_bytes(descriptor[..4].try_into().unwrap());
    let length = u32::from_le_bytes(descriptor[4..].try_into().unwrap()) as usize;
    assert_eq!(length, expected_length);
    assert_eq!(live.len(), 1, "exactly the output buffer is handed over");
    let (address, align) = live[0];
    assert_eq!(address as u32, pointer);
    assert_eq!(align, 8);
    assert_eq!(address % 8, 0);
    // SAFETY: `address` is the live output block of `length` bytes.
    let output = unsafe { std::slice::from_raw_parts(address as *const u8, length).to_vec() };
    release_and_check(pdf_rotate_dealloc, address, length, 8);
    (status, descriptor, Some(output))
}

#[test]
fn rotate_run_hands_over_the_rotated_pdf() {
    let input = pdf("R", 2, false);
    for degrees in [90, 180, 270, -90, 450, 0] {
        let expected = pdfc_ops::rotate_pdf_right_angle(&input, degrees).unwrap();
        let (status, _, output) = run_rotate(&input, degrees, expected.len());
        assert_eq!(status, STATUS_OK);
        let output = output.unwrap();
        assert_eq!(output, expected);
        let doc = Document::load(&output).unwrap();
        for page in doc.page_ids() {
            let rotate = doc.get_dictionary(page).unwrap().get(b"Rotate").unwrap();
            assert_eq!(rotate.as_i64().unwrap(), i64::from(degrees).rem_euclid(360));
        }
    }
}

#[test]
fn rotate_run_statuses() {
    let good = pdf("ok", 1, false);
    for degrees in [45, 1, -1, 91, i32::MIN, i32::MAX] {
        let (status, descriptor, _) = run_rotate(&good, degrees, 1);
        assert_eq!(status, STATUS_UNSUPPORTED, "{degrees}");
        assert_eq!(descriptor, [SENTINEL; 8]);
    }
    let (status, descriptor, _) = run_rotate(&pdf("enc", 1, true), 90, 1);
    assert_eq!(status, STATUS_UNSUPPORTED);
    assert_eq!(descriptor, [SENTINEL; 8]);
    for bad in [&b"garbage"[..], b"%PDF-1.7\n", b""] {
        let (status, descriptor, _) = run_rotate(bad, 90, 1);
        assert_eq!(status, STATUS_INVALID);
        assert_eq!(descriptor, [SENTINEL; 8]);
    }
}

#[test]
#[allow(unsafe_code)]
fn rotate_run_rejects_null_pointers_and_empty_input() {
    let input = rotate_buffer(&pdf("n", 1, false));
    let result = rotate_buffer(&[SENTINEL; 8]);
    // SAFETY: null pointers and a zero length are rejected before any access.
    unsafe {
        assert_eq!(
            pdf_rotate_run(ptr::null(), input.length, 90, result.pointer),
            STATUS_INVALID
        );
        assert_eq!(
            pdf_rotate_run(input.pointer, input.length, 90, ptr::null_mut()),
            STATUS_INVALID
        );
        assert_eq!(
            pdf_rotate_run(input.pointer, 0, 90, result.pointer),
            STATUS_INVALID
        );
        // Even an unsupported angle reports "invalid" for missing input.
        assert_eq!(
            pdf_rotate_run(ptr::null(), 0, 45, result.pointer),
            STATUS_INVALID
        );
    }
    assert_eq!(result.bytes(), [SENTINEL; 8]);
}

// ----- allocators ------------------------------------------------------------------

type Alloc = extern "C" fn(usize) -> *mut u8;
type Free = unsafe extern "C" fn(*mut u8, usize);

const ALLOCATORS: [(&str, Alloc, Free, usize); 3] = [
    ("size", size_analyzer_alloc, size_analyzer_dealloc, 1),
    ("merge", pdf_merge_alloc, pdf_merge_dealloc, 1),
    ("rotate", pdf_rotate_alloc, pdf_rotate_dealloc, 8),
];

#[test]
#[allow(unsafe_code)]
fn allocators_return_zeroed_aligned_blocks_freed_with_the_same_layout() {
    for (label, alloc, free, align) in ALLOCATORS {
        for length in [1_usize, 7, 48, 4096, 100_003] {
            let mut pointer = ptr::null_mut();
            let (_, live) = watching(length, || {
                pointer = alloc(length);
                0
            });
            assert!(!pointer.is_null(), "{label} {length}");
            assert_eq!(live, [(pointer as usize, align)], "{label} {length}");
            assert_eq!(pointer as usize % align, 0);
            // SAFETY: a fresh block of `length` bytes.
            let block = unsafe { std::slice::from_raw_parts(pointer, length) };
            assert!(block.iter().all(|&b| b == 0), "{label}: zeroed");
            release_and_check(free, pointer as usize, length, align);
        }
    }
}

#[test]
#[allow(unsafe_code)]
fn zero_length_and_null_buffers() {
    for (label, alloc, free, _) in ALLOCATORS {
        let pointer = alloc(0);
        assert!(
            !pointer.is_null(),
            "{label}: zero-length allocations are non-null"
        );
        FREED.with(|freed| freed.set((0, 0, 0)));
        // SAFETY: freeing a zero-length block or null is a documented no-op.
        unsafe {
            free(pointer, 0);
            free(ptr::null_mut(), 0);
            free(ptr::null_mut(), 64);
        }
        assert_eq!(FREED.with(Cell::get), (0, 0, 0), "{label}: nothing freed");
    }
}

#[test]
fn impossible_allocations_return_null() {
    for (label, alloc, _, _) in ALLOCATORS {
        assert!(alloc(usize::MAX).is_null(), "{label}");
        assert!(alloc(isize::MAX as usize).is_null(), "{label}");
    }
}

#[test]
fn status_codes_match_the_original_abi() {
    assert_eq!((STATUS_OK, STATUS_INVALID, STATUS_UNSUPPORTED), (0, 1, 2));
}

/// A panic inside an `extern "C"` function aborts the process, so simply
/// surviving this loop shows that malformed input never panics across the
/// ABI.
#[test]
fn truncated_inputs_never_abort() {
    let good = pdf("trunc", 2, false);
    for end in (0..good.len()).step_by(13) {
        let prefix = &good[..end];
        let (status, _) = run_size(prefix);
        assert!([STATUS_OK, STATUS_INVALID, STATUS_UNSUPPORTED].contains(&status));
        let expected = pdfc_ops::merge_pdfs(&[prefix]).map_or(1, |out| out.len());
        let (status, _, _) = run_merge(&pack(&[prefix]), expected);
        assert!([STATUS_OK, STATUS_INVALID, STATUS_UNSUPPORTED].contains(&status));
        let expected = pdfc_ops::rotate_pdf_right_angle(prefix, 90).map_or(1, |out| out.len());
        let (status, _, _) = run_rotate(prefix, 90, expected);
        assert!([STATUS_OK, STATUS_INVALID, STATUS_UNSUPPORTED].contains(&status));
    }
}
