//! unpacks .tar.gz and plain .tar backups, checks the fingerprint, puts files back where they came from
use crate::helpers::{ConflictResolutionMode, Progress, adjust_path, get_fingered};
use crate::{dlog, elog};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
};
use flate2::read::GzDecoder;
use tar::Archive;

pub(crate) enum ArchiveSource {
    Plain(File),
    Gzip { decoder: Box<GzDecoder<File>>, pos: u64 },
}

impl Read for ArchiveSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(f) => f.read(buf),
            Self::Gzip { decoder, pos } => {
                let n = decoder.read(buf)?;
                *pos += n as u64;
                Ok(n)
            }
        }
    }
}

impl Seek for ArchiveSource {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        match self {
            Self::Plain(f) => f.seek(to),
            // gzip can't seek, so forward skips read and discard
            Self::Gzip { decoder, pos } => match to {
                SeekFrom::Current(n) if n >= 0 => {
                    let copied = io::copy(&mut decoder.by_ref().take(n as u64), &mut io::sink())?;
                    *pos += copied;
                    if copied < n as u64 {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "archive ended inside an entry",
                        ));
                    }
                    Ok(*pos)
                }
                _ => Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "gzip archives only seek forward",
                )),
            },
        }
    }
}

/// opens a backup as gzip or plain tar, decided by the magic bytes
pub(crate) fn open_archive(path: &Path) -> io::Result<ArchiveSource> {
    let mut file = File::open(path)?;
    let mut magic = [0u8; 2];
    file.read_exact(&mut magic)?;
    file.seek(SeekFrom::Start(0))?;
    if magic == [0x1f, 0x8b] {
        Ok(ArchiveSource::Gzip {
            decoder: Box::new(GzDecoder::new(file)),
            pos: 0,
        })
    } else {
        Ok(ArchiveSource::Plain(file))
    }
}

/// what the user picked when a restore hits a conflict, sent back from the ui
pub enum ConflictAnswer {
    Overwrite,
    OverwriteAll,
    Skip,
    SkipAll,
    Rename,
    RenameAll,
}

#[derive(Clone, Copy)]
enum StickyChoice {
    Overwrite,
    Skip,
    Rename,
}

/// figures out where to actually write, or None if we're skipping it
fn resolve_conflict(
    dest: &Path,
    mode: ConflictResolutionMode,
    ch: &Option<(mpsc::Sender<PathBuf>, mpsc::Receiver<ConflictAnswer>)>,
    sticky: &mut Option<StickyChoice>,
) -> Option<PathBuf> {
    if !dest.exists() {
        return Some(dest.to_path_buf());
    }
    if let Some(choice) = sticky {
        return match choice {
            StickyChoice::Overwrite => Some(dest.to_path_buf()),
            StickyChoice::Skip => None,
            StickyChoice::Rename => Some(unique_path(dest)),
        };
    }
    match mode {
        ConflictResolutionMode::Overwrite => Some(dest.to_path_buf()),
        ConflictResolutionMode::Skip => None,
        ConflictResolutionMode::Rename => Some(unique_path(dest)),
        ConflictResolutionMode::Prompt => {
            if let Some((tx, rx)) = ch {
                if tx.send(dest.to_path_buf()).is_err() {
                    return None;
                }
                match rx.recv() {
                    Ok(ConflictAnswer::Overwrite) => Some(dest.to_path_buf()),
                    Ok(ConflictAnswer::OverwriteAll) => {
                        *sticky = Some(StickyChoice::Overwrite);
                        Some(dest.to_path_buf())
                    }
                    Ok(ConflictAnswer::Skip) => None,
                    Ok(ConflictAnswer::SkipAll) => {
                        *sticky = Some(StickyChoice::Skip);
                        None
                    }
                    Ok(ConflictAnswer::Rename) => Some(unique_path(dest)),
                    Ok(ConflictAnswer::RenameAll) => {
                        *sticky = Some(StickyChoice::Rename);
                        Some(unique_path(dest))
                    }
                    Err(_) => None,
                }
            } else {
                Some(dest.to_path_buf())
            }
        }
    }
}

/// tacks on _1, _2 etc before the extension till we find a free name
fn unique_path(dest: &Path) -> PathBuf {
    let stem = dest.file_stem().unwrap_or_default().to_string_lossy();
    let ext = dest
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let parent = dest.parent().unwrap_or_else(|| Path::new(""));
    let mut i = 1u32;
    loop {
        let candidate = parent.join(format!("{stem}_{i}{ext}"));
        if !candidate.exists() {
            return candidate;
        }
        i += 1;
    }
}

/// swap backslashes for / so paths compare consistently
fn canon<S: AsRef<str>>(s: S) -> String {
    s.as_ref().replace('\\', "/")
}

/// restores from the tar, if selected is given only those paths get restored
pub fn restore_backup(
    zip_path: &Path,
    selected: Option<Vec<String>>,
    status: Arc<Mutex<String>>,
    progress: &Progress,
    verbose: bool,
    mode: ConflictResolutionMode,
    conflict_ch: Option<(mpsc::Sender<PathBuf>, mpsc::Receiver<ConflictAnswer>)>,
) -> Result<(), String> {
    *status.lock().unwrap() = "Restoring backup…".into();

    let mut archive = Archive::new(open_archive(zip_path).map_err(|e| {
        let msg = format!("ERROR: cannot open archive {}: {e}", zip_path.display());
        elog!("{msg}");
        msg
    })?);
    let mut path_map: HashMap<String, PathBuf> = HashMap::new();
    let mut valid_fingerprint = false;

    for entry_res in archive.entries_with_seek().map_err(|e| e.to_string())? {
        let mut entry = entry_res.map_err(|e| e.to_string())?;
        let header_path = entry.path().map_err(|e| e.to_string())?;
        let entry_name = header_path.to_string_lossy();

        if entry_name == "fingerprint.txt" {
            let mut txt = String::new();
            entry.read_to_string(&mut txt).map_err(|e| e.to_string())?;

            // bail if the fingerprint doesn't match this build
            if txt.contains(get_fingered()) {
                valid_fingerprint = true;

                for line in txt.lines().filter(|l| l.contains(": ")) {
                    if let Some((uuid, p)) = line.split_once(": ") {
                        path_map.insert(uuid.to_string(), PathBuf::from(p.trim()));
                    }
                }
            }
            break;
        }
    }

    if !valid_fingerprint {
        elog!(
            "ERROR: restore aborted — invalid or missing backup fingerprint in {}",
            zip_path.display()
        );
        return Err("Invalid backup fingerprint.".into());
    }

    if verbose {
        dlog!("[fingerprint] loaded, {} uuids", path_map.len());
    }

    let mut to_extract: HashSet<String> = HashSet::new();

    if let Some(human_sel_raw) = &selected {
        let human_sel: HashSet<String> = human_sel_raw.iter().map(canon).collect();

        for (uuid, orig) in &path_map {
            let parent_c = canon(orig.parent().unwrap_or(orig).display().to_string());
            let item_name = orig.file_name().unwrap_or_default().to_string_lossy();
            let base = format!("{parent_c}/{item_name}");
            let base_slash = format!("{base}/");

            if human_sel.contains(&base) {
                to_extract.insert(uuid.clone());

                if let Some(ext) = orig.extension().and_then(|e| e.to_str()) {
                    to_extract.insert(format!("{uuid}.{ext}"));
                }
            }

            for h in &human_sel {
                if let Some(rest) = h.strip_prefix(&base_slash) {
                    to_extract.insert(format!("{uuid}/{rest}"));
                }
            }
        }
    }

    // counting as we go so we don't have to walk the archive twice
    let mut total_files: u32 = 0;
    {
        let mut count_archive = Archive::new(open_archive(zip_path).map_err(|e| {
            let msg = format!(
                "ERROR: cannot reopen archive for counting {}: {e}",
                zip_path.display()
            );
            elog!("{msg}");
            msg
        })?);
        for entry_res in count_archive
            .entries_with_seek()
            .map_err(|e| e.to_string())?
        {
            let entry = entry_res.map_err(|e| e.to_string())?;
            let header_path = entry.path().map_err(|e| e.to_string())?;
            let path_in_tar = header_path.to_string_lossy().into_owned();
            if path_in_tar == "fingerprint.txt" {
                continue;
            }
            if selected.is_some()
                && !to_extract.contains(&path_in_tar)
                && !to_extract.iter().any(|s| {
                    path_in_tar.len() > s.len()
                        && path_in_tar.as_bytes()[s.len()] == b'/'
                        && path_in_tar.starts_with(s.as_str())
                })
            {
                continue;
            }
            total_files += 1;
        }
        // reading to the end makes flate2 check the gzip crc
        io::copy(&mut count_archive.into_inner(), &mut io::sink()).map_err(|e| {
            let msg = format!("ERROR: archive is corrupt {}: {e}", zip_path.display());
            elog!("{msg}");
            msg
        })?;
    }
    let total_files = total_files.max(1);
    let mut done: u32 = 0;

    if verbose {
        dlog!("[select]  to_extract = {to_extract:?}");
    }

    let current_home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("C:\\"));
    let mut archive = Archive::new(open_archive(zip_path).map_err(|e| {
        let msg = format!(
            "ERROR: cannot reopen archive for extraction {}: {e}",
            zip_path.display()
        );
        elog!("{msg}");
        msg
    })?);

    if verbose {
        dlog!("[extract] scanning archive…");
    }
    let mut restored_count = 0;
    let mut sticky: Option<StickyChoice> = None;

    for entry_res in archive.entries_with_seek().map_err(|e| e.to_string())? {
        let mut entry = entry_res.map_err(|e| e.to_string())?;
        let tar_path_ref = entry.path().map_err(|e| e.to_string())?;
        let path_in_tar = tar_path_ref.to_string_lossy().into_owned();

        if path_in_tar == "fingerprint.txt" {
            continue;
        }

        // if a selection was given, skip anything that's not an exact match or
        // inside a selected folder (uuid/ prefix)
        if selected.is_some()
            && !to_extract.contains(&path_in_tar)
            && !to_extract.iter().any(|s| {
                path_in_tar.len() > s.len()
                    && path_in_tar.as_bytes()[s.len()] == b'/'
                    && path_in_tar.starts_with(s.as_str())
            })
        {
            if verbose {
                dlog!("[skip]    {path_in_tar}  (not selected)");
            }
            continue;
        }

        let tar_path = Path::new(&path_in_tar);
        let root_component = match tar_path.components().next() {
            Some(c) => c.as_os_str().to_string_lossy().into_owned(),
            None => {
                if verbose {
                    dlog!("[skip]    {path_in_tar}  (empty path)");
                }
                continue;
            }
        };

        // uuid prefix = folder root
        if let Some(orig_base) = path_map.get(&root_component) {
            let adjusted_base = adjust_path(orig_base, &current_home, verbose);
            let rel = tar_path
                .strip_prefix(Path::new(&root_component))
                .unwrap_or_else(|_| Path::new(""));

            let unpack_to = adjusted_base.join(rel);
            if entry.header().entry_type().is_dir() {
                if verbose {
                    dlog!("[mkdir] {path_in_tar} -> {}", unpack_to.display());
                }
                fs::create_dir_all(&unpack_to).map_err(|e| {
                    let msg = format!(
                        "ERROR: failed to create directory {}: {e}",
                        unpack_to.display()
                    );
                    elog!("{msg}");
                    msg
                })?;
                restored_count += 1;
                done += 1;
                progress.set((done * 100) / total_files);
                continue;
            }
            if verbose {
                dlog!("[write] dir {path_in_tar}  →  {}", unpack_to.display());
            }

            if let Some(final_path) = resolve_conflict(&unpack_to, mode, &conflict_ch, &mut sticky)
            {
                if let Some(dir) = final_path.parent() {
                    fs::create_dir_all(dir).map_err(|e| {
                        let msg = format!("ERROR: failed to create dir {}: {e}", dir.display());
                        elog!("{msg}");
                        msg
                    })?;
                }
                entry.unpack(&final_path).map_err(|e| {
                    let msg = format!(
                        "ERROR: failed to unpack {} → {}: {e}",
                        path_in_tar,
                        final_path.display()
                    );
                    elog!("{msg}");
                    msg
                })?;
                restored_count += 1;
            } else {
                if verbose {
                    dlog!("[skip] conflict: {}", unpack_to.display());
                }
            }
            done += 1;
            progress.set((done * 100) / total_files);
        }
        // uuid.ext = standalone file
        else if let Some((uuid_part, _ext)) = root_component.split_once('.') {
            if let Some(orig_file) = path_map.get(uuid_part) {
                let unpack_to = adjust_path(orig_file, &current_home, verbose);
                if verbose {
                    dlog!("[write] file {path_in_tar}  →  {}", unpack_to.display());
                }

                if let Some(final_path) =
                    resolve_conflict(&unpack_to, mode, &conflict_ch, &mut sticky)
                {
                    if let Some(dir) = final_path.parent() {
                        fs::create_dir_all(dir).map_err(|e| {
                            let msg = format!("ERROR: failed to create dir {}: {e}", dir.display());
                            elog!("{msg}");
                            msg
                        })?;
                    }
                    entry.unpack(&final_path).map_err(|e| {
                        let msg = format!(
                            "ERROR: failed to unpack {} → {}: {e}",
                            path_in_tar,
                            final_path.display()
                        );
                        elog!("{msg}");
                        msg
                    })?;
                    restored_count += 1;
                } else {
                    if verbose {
                        dlog!("[skip] conflict: {}", unpack_to.display());
                    }
                }
                done += 1;
                progress.set((done * 100) / total_files);
            } else {
                if verbose {
                    dlog!("[skip]    {path_in_tar}  (uuid not in map)");
                }
            }
        } else {
            if verbose {
                dlog!("[skip]    {path_in_tar}  (no handler)");
            }
        }
    }

    if verbose {
        dlog!("[done]   restored {restored_count} entries");
    }
    *status.lock().unwrap() = "✅ Restore complete.".into();
    progress.done();
    Ok(())
}
