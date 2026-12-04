//! Turning generated assembly into an executable with `as` and `ld`, and
//! running it. No C compiler or libc is involved: the generated code
//! provides its own `_start` and makes system calls directly.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::{SystemTime, UNIX_EPOCH};

/// A temporary directory that is deleted when dropped.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    pub fn new() -> io::Result<TempDir> {
        // The process id and the time make the name unique enough for
        // concurrent runs (the test suite runs many at once).
        let nanos = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(duration) => duration.as_nanos(),
            Err(_) => 0,
        };
        let name = format!("ferrite-{}-{nanos}", std::process::id());
        let path = std::env::temp_dir().join(name);
        fs::create_dir_all(&path)?;
        Ok(TempDir { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // Nothing useful to do if cleanup fails.
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Assembles `asm` and links it into the executable `output`. Intermediate
/// files go in `work_dir`. On failure, returns a message that includes the
/// tool's own error output.
pub fn assemble_and_link(asm: &str, output: &Path, work_dir: &Path) -> Result<(), String> {
    let asm_path = work_dir.join("program.s");
    let object_path = work_dir.join("program.o");
    if let Err(err) = fs::write(&asm_path, asm) {
        return Err(format!("could not write `{}`: {err}", asm_path.display()));
    }

    run_tool(
        "as",
        &[
            "--64".as_ref(),
            "-o".as_ref(),
            object_path.as_os_str(),
            asm_path.as_os_str(),
        ],
    )?;
    run_tool(
        "ld",
        &["-o".as_ref(), output.as_os_str(), object_path.as_os_str()],
    )?;
    Ok(())
}

/// Runs an external tool, turning a failure into an error message that
/// shows its stderr.
fn run_tool(program: &str, args: &[&std::ffi::OsStr]) -> Result<(), String> {
    let output = match Command::new(program).args(args).output() {
        Ok(output) => output,
        Err(err) => return Err(format!("could not run `{program}`: {err}")),
    };
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(format!(
        "`{program}` failed ({}):\n{}",
        output.status,
        stderr.trim_end()
    ))
}

/// Runs a compiled program, letting it use this process's stdin, stdout
/// and stderr.
pub fn run_executable(path: &Path) -> Result<ExitStatus, String> {
    match Command::new(path).status() {
        Ok(status) => Ok(status),
        Err(err) => Err(format!("could not run `{}`: {err}", path.display())),
    }
}
