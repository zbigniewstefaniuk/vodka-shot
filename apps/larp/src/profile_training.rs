use std::ffi::{CString, c_char, c_int};
use std::time::Duration;

use anyhow::{Context, Result};

const SAVE_EVERY: Duration = Duration::from_secs(30);
const FOLDER: &str = "profile-training";
const FILE_PATTERN: &str = "vodka-%p.profraw";

unsafe extern "C" {
    fn __llvm_profile_set_filename(name: *const c_char);
    fn __llvm_profile_write_file() -> c_int;
}

pub fn start() -> Result<()> {
    let program = std::env::current_exe()?;
    let folder = program
        .parent()
        .context("the program has no folder")?
        .join(FOLDER);
    std::fs::create_dir_all(&folder)?;
    let pattern = folder.join(FILE_PATTERN);
    let name = CString::new(pattern.to_str().context("the profile path is not UTF-8")?)?;
    unsafe { __llvm_profile_set_filename(name.as_ptr()) };
    tracing::info!(folder = %folder.display(), "profile training: on");
    std::thread::Builder::new()
        .name("profile-training".to_owned())
        .spawn(save_repeatedly)?;
    Ok(())
}

fn save_repeatedly() {
    loop {
        std::thread::sleep(SAVE_EVERY);
        let failed = unsafe { __llvm_profile_write_file() } != 0;
        if failed {
            tracing::warn!("profile training: the profile was not saved");
        }
    }
}
