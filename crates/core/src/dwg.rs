//! DWG through LibreDWG's command-line converters.
//!
//! LibreDWG (GPL-3.0-or-later, compatible with this program's licence) ships `dwg2dxf` and
//! `dxf2dwg`. Rather than linking the C library, LineWork runs those programs in a child
//! process and goes through the DXF reader and writer:
//!
//! * a malformed DWG that crashes or hangs the decoder cannot take the editor (and the
//!   user's unsaved work) down with it — a hang is killed after a timeout;
//! * no C toolchain or FFI bindings are needed to build LineWork, and the converter can be
//!   upgraded independently, since its DWG support improves release by release;
//! * everything the DXF importer understands is understood for DWG too.
//!
//! The converters are looked up in `$LINEWORK_LIBREDWG` (a directory), then on `PATH`,
//! then next to the LineWork executable and in a few customary install prefixes.

use crate::dxf::{self, DxfReport};
use crate::model::Drawing;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, thiserror::Error)]
pub enum DwgError {
    #[error(
        "DWG support needs LibreDWG's `{0}` program; install LibreDWG (https://www.gnu.org/software/libredwg/) \
         or point $LINEWORK_LIBREDWG at the folder containing it"
    )]
    NotInstalled(&'static str),
    #[error("{program} failed: {message}")]
    Failed { program: String, message: String },
    #[error("{0} did not finish in time and was stopped")]
    Timeout(String),
    #[error("the converted DXF could not be read: {0}")]
    Dxf(#[from] dxf::DxfError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Paths of the LibreDWG converters.
#[derive(Debug, Clone)]
pub struct Converter {
    pub dwg2dxf: Option<PathBuf>,
    pub dxf2dwg: Option<PathBuf>,
    pub timeout: Duration,
}

impl Default for Converter {
    fn default() -> Self {
        Self::find()
    }
}

impl Converter {
    /// Locate the converters (either may be missing).
    pub fn find() -> Self {
        Converter { dwg2dxf: locate("dwg2dxf"), dxf2dwg: locate("dxf2dwg"), timeout: Duration::from_secs(120) }
    }

    /// Converters from a known directory (tests, settings).
    pub fn in_dir(dir: &Path) -> Self {
        let get = |n: &str| Some(dir.join(exe(n))).filter(|p| p.is_file());
        Converter { dwg2dxf: get("dwg2dxf"), dxf2dwg: get("dxf2dwg"), timeout: Duration::from_secs(120) }
    }

    pub fn can_read(&self) -> bool {
        self.dwg2dxf.is_some()
    }
    pub fn can_write(&self) -> bool {
        self.dxf2dwg.is_some()
    }

    /// Read a DWG file: DWG → temporary DXF → drawing.
    pub fn read(&self, path: &Path) -> Result<(Drawing, DxfReport), DwgError> {
        let tool = self.dwg2dxf.as_deref().ok_or(DwgError::NotInstalled("dwg2dxf"))?;
        let tmp = TempDir::new()?;
        let out = tmp.0.join("in.dxf");
        let log = run(tool, &[os("-y"), os("-o"), out.clone().into(), path.into()], self.timeout)?;
        // LibreDWG exits 0 for recoverable errors, and may leave no output for fatal ones.
        let bytes = std::fs::read(&out).map_err(|_| failed(tool, &log, "no DXF was produced"))?;
        let (d, mut report) = dxf::read_dxf(&bytes)?;
        if let Some(v) = &mut report.version {
            *v = format!("{v} (DWG via LibreDWG)");
        }
        report.warnings.extend(log_warnings(&log));
        Ok((d, report))
    }

    /// Write a DWG file: drawing → temporary DXF R2000 → DWG R2000.
    pub fn write(&self, d: &Drawing, path: &Path) -> Result<(), DwgError> {
        let tool = self.dxf2dwg.as_deref().ok_or(DwgError::NotInstalled("dxf2dwg"))?;
        let tmp = TempDir::new()?;
        let src = tmp.0.join("out.dxf");
        let dst = tmp.0.join("out.dwg");
        std::fs::write(&src, dxf::write_dxf(d))?;
        let log = run(tool, &[os("-y"), os("-o"), dst.clone().into(), src.into()], self.timeout)?;
        match std::fs::metadata(&dst) {
            Ok(m) if m.len() > 0 => {}
            _ => return Err(failed(tool, &log, "no DWG was produced")),
        }
        // Copy rather than rename: the temp folder may be on another file system.
        // Write next to the target first so a failure never leaves a half-written drawing.
        let part = path.with_extension("dwg.part");
        std::fs::copy(&dst, &part)?;
        std::fs::rename(&part, path).inspect_err(|_| {
            let _ = std::fs::remove_file(&part);
        })?;
        Ok(())
    }
}

fn os(s: &str) -> std::ffi::OsString {
    s.into()
}

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

fn locate(name: &str) -> Option<PathBuf> {
    let file = exe(name);
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(d) = std::env::var_os("LINEWORK_LIBREDWG") {
        dirs.push(d.into());
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    if let Some(d) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        dirs.push(d.join("libredwg"));
        dirs.push(d);
    }
    for d in ["/usr/local/bin", "/opt/libredwg/bin", "/opt/homebrew/bin", "/usr/bin"] {
        dirs.push(d.into());
    }
    dirs.into_iter().map(|d| d.join(&file)).find(|p| p.is_file())
}

fn failed(tool: &Path, log: &str, fallback: &str) -> DwgError {
    let tail: Vec<&str> = log.lines().filter(|l| !l.trim().is_empty()).collect();
    let message = match tail.len() {
        0 => fallback.to_string(),
        n => tail[n.saturating_sub(3)..].join(" / "),
    };
    DwgError::Failed { program: tool_name(tool), message }
}

fn tool_name(tool: &Path) -> String {
    tool.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The converter's diagnostic lines worth showing (it is chatty at its default level).
fn log_warnings(log: &str) -> Vec<String> {
    log.lines()
        .map(str::trim)
        .filter(|l| {
            let lower = l.to_ascii_lowercase();
            lower.starts_with("error") || lower.starts_with("warning")
        })
        .take(20)
        .map(str::to_string)
        .collect()
}

/// Run a converter with a timeout; returns its stderr+stdout text.
fn run(tool: &Path, args: &[std::ffi::OsString], timeout: Duration) -> Result<String, DwgError> {
    let mut child =
        Command::new(tool).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    // Drain both pipes on threads so a verbose converter can't block on a full pipe.
    let drain = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut s = Vec::new();
            if let Some(mut r) = r {
                let _ = (&mut r).take(1 << 20).read_to_end(&mut s);
                let _ = std::io::copy(&mut r, &mut std::io::sink());
            }
            String::from_utf8_lossy(&s).into_owned()
        })
    };
    let err = drain(child.stderr.take().map(|r| Box::new(r) as Box<dyn Read + Send>));
    let out = drain(child.stdout.take().map(|r| Box::new(r) as Box<dyn Read + Send>));
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(DwgError::Timeout(tool_name(tool)));
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let log = err.join().unwrap_or_default() + &out.join().unwrap_or_default();
    if status.success() {
        Ok(log)
    } else {
        Err(failed(tool, &log, &format!("exit status {status}")))
    }
}

/// A private temporary folder, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> std::io::Result<Self> {
        static N: AtomicU32 = AtomicU32::new(0);
        let base = std::env::temp_dir();
        loop {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0);
            let p =
                base.join(format!("linework-dwg-{}-{}-{nanos}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
            match std::fs::create_dir(&p) {
                Ok(()) => return Ok(TempDir(p)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A stand-in converter with LibreDWG's command line (`-y -o OUT IN`). The "DWG" it
    /// handles is the DXF text itself, behind a marker line, so the plumbing (arguments,
    /// temp files, exit codes, logs, timeouts) is tested without LibreDWG installed.
    fn fake_tools(behaviour: &str) -> (TempDir, Converter) {
        let dir = TempDir::new().unwrap();
        let script = format!(
            "#!/bin/sh\n\
             while [ $# -gt 1 ]; do case \"$1\" in -o) out=\"$2\"; shift 2;; *) shift;; esac; done\n\
             in=\"$1\"\n{behaviour}\n\
             case \"$0\" in\n\
               *dwg2dxf) echo 'Warning: unknown object 42' >&2; tail -n +2 \"$in\" > \"$out\";;\n\
               *dxf2dwg) {{ echo FAKEDWG; cat \"$in\"; }} > \"$out\";;\n\
             esac\n"
        );
        for name in ["dwg2dxf", "dxf2dwg"] {
            let p = dir.0.join(name);
            std::fs::write(&p, &script).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let c = Converter::in_dir(&dir.0);
        (dir, c)
    }

    #[test]
    fn round_trip_through_converters() {
        let (dir, c) = fake_tools("");
        assert!(c.can_read() && c.can_write());
        let doc = crate::testutil::sample_drawing();
        let path = dir.0.join("sample.dwg");
        c.write(&doc, &path).unwrap();
        assert!(std::fs::read_to_string(&path).unwrap().starts_with("FAKEDWG"));
        let (back, report) = c.read(&path).unwrap();
        assert_eq!(back.entities.len(), doc.entities.len());
        assert!(report.version.unwrap().contains("DWG via LibreDWG"));
        assert_eq!(report.warnings.last().map(String::as_str), Some("Warning: unknown object 42"));
    }

    #[test]
    fn reports_failures_and_timeouts() {
        let (dir, mut c) = fake_tools("echo 'ERROR: Invalid DWG, magic: XXXX' >&2; exit 1");
        let path = dir.0.join("bad.dwg");
        std::fs::write(&path, "junk").unwrap();
        let e = c.read(&path).unwrap_err().to_string();
        assert!(e.contains("dwg2dxf failed") && e.contains("Invalid DWG"), "{e}");

        let (_d2, c2) = fake_tools("exit 0"); // "succeeds" but writes nothing
        assert!(c2.read(&path).unwrap_err().to_string().contains("no DXF was produced"));

        let (_d3, slow) = fake_tools("sleep 5");
        c = slow;
        c.timeout = Duration::from_millis(200);
        let t = Instant::now();
        assert!(matches!(c.read(&path), Err(DwgError::Timeout(_))));
        assert!(t.elapsed() < Duration::from_secs(3));

        let none = Converter { dwg2dxf: None, dxf2dwg: None, timeout: c.timeout };
        assert!(matches!(none.read(&path), Err(DwgError::NotInstalled("dwg2dxf"))));
    }
}
