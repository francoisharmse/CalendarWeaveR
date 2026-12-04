use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Write a file atomically by creating a unique sibling temporary file and renaming it.
pub fn write_atomic(path: &Path, content: &str, mode: u32) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("file");
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id();

    let mut last_err = None;
    for attempt in 0..100u32 {
        let tmp = parent.join(format!(".{name}-{pid}-{nonce}-{attempt}.tmp"));
        let result = try_write_tmp(&tmp, content, mode).and_then(|_| fs::rename(&tmp, path));
        match result {
            Ok(()) => return Ok(()),
            Err(err) => {
                let _ = fs::remove_file(&tmp);
                // Retry only collisions while creating the temp file.
                if err.kind() == io::ErrorKind::AlreadyExists {
                    last_err = Some(err);
                    continue;
                }
                return Err(err);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create temporary file",
        )
    }))
}

fn try_write_tmp(tmp: &Path, content: &str, mode: u32) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(tmp)?;
    let result = file
        .write_all(content.as_bytes())
        .and_then(|_| file.sync_all());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if result.is_ok() {
            fs::set_permissions(tmp, fs::Permissions::from_mode(mode))?;
        }
    }
    #[cfg(not(unix))]
    let _ = mode;
    result
}
