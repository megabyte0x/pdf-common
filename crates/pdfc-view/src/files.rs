//! Files, read whole.
use std::fs::File;
use std::io::{Read, Result, Seek, SeekFrom};
use std::path::Path;

/// Bytes worth a thread.
const PART_BYTES_MIN: usize = 1 << 20;
/// Threads that read.
const THREADS_MAX: usize = 16;

/// Reads a file, a large one on several threads: most of the time goes to
/// copying it into memory nobody has touched yet.
pub(crate) fn read(path: &Path) -> Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let size = usize::try_from(file.metadata()?.len()).unwrap_or(usize::MAX);
    let threads = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(THREADS_MAX);
    let part = size.div_ceil(threads).max(PART_BYTES_MIN);
    if size <= part {
        let mut data = Vec::with_capacity(size);
        file.read_to_end(&mut data)?;
        return Ok(data);
    }
    let mut data = vec![0; size];
    std::thread::scope(|s| {
        let parts: Vec<_> = data
            .chunks_mut(part)
            .enumerate()
            .map(|(i, to)| {
                s.spawn(move || {
                    let mut file = File::open(path)?;
                    file.seek(SeekFrom::Start((i * part) as u64))?;
                    file.read_exact(to)
                })
            })
            .collect();
        parts.into_iter().try_for_each(|p| match p.join() {
            Ok(r) => r,
            Err(e) => std::panic::resume_unwind(e),
        })
    })?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    #[test]
    fn large_files_come_whole() {
        let name = format!("pdfc-view-files-{}", std::process::id());
        let path = std::env::temp_dir().join(name);
        for size in [0, 5, (1 << 20) + 1, 5_000_001] {
            let made: Vec<u8> = (0..size as u32).map(|i| (i % 251) as u8).collect();
            std::fs::write(&path, &made).unwrap();
            assert!(super::read(&path).unwrap() == made, "{size}");
        }
        std::fs::remove_file(&path).unwrap();
        assert!(super::read(&path).is_err());
    }
}
